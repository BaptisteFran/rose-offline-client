//! Geometry for the dedicated RoseBrowser instance maps. The packaged plan is
//! needed before JoinZoneRequest; the server's Layout snapshot comes after it.

use anyhow::{ensure, Context, Result};
use arrayvec::ArrayVec;
use bevy::{
    math::{Vec2, Vec3},
    prelude::{Image, Mesh, Resource},
    render::{
        mesh::PrimitiveTopology,
        render_resource::AddressMode,
        texture::{CompressedImageFormats, ImageSampler, ImageType},
    },
};
use bevy_rapier3d::prelude::Collider;
use rose_data::{DungeonLayout, ZoneId};
use rose_file_readers::{VfsFile, VirtualFilesystem};

// The JS stage translates its local-metre export by (5200, 5200, 0).
// Keep the plan and all movement queries in absolute server cm.
pub(crate) const ORIGIN_CM: f32 = 520_000.0;
pub(super) const MAP_TRANSLATION: Vec3 = Vec3::new(5200.0, 0.0, -5200.0);
const STEP_CM: f32 = 150.0;
const LIP_CM: f32 = 20.0;
const MAX_SAMPLES: usize = 256 * 1024;
const MAX_SHAPES: usize = 256;

pub(crate) struct PackagedDungeonMap {
    pub zone_id: ZoneId,
    pub dungeon_id: u16,
    pub name: String,
    pub layout: DungeonLayout,
    pub theme: DungeonTheme,
}

impl PackagedDungeonMap {
    pub(super) fn bind_layout(&self, dungeon_id: u16, layout: &DungeonLayout) -> Result<()> {
        ensure!(
            dungeon_id == self.dungeon_id,
            "Layout for dungeon {dungeon_id} does not belong to map {} (dungeon {})",
            self.zone_id.get(),
            self.dungeon_id
        );
        FloorPlan::new(layout)?;
        Ok(())
    }
}

/// The active map's fence, in server cm (+X, +Y). Cleared on Left or zone change.
/// The packaged plan bootstraps the map; the matching Layout packet replaces it.
#[derive(Resource)]
pub struct ActiveDungeonLayout {
    pub zone_id: ZoneId,
    pub dungeon_id: u16,
    pub layout: DungeonLayout,
}

impl ActiveDungeonLayout {
    pub fn clamp_move(&self, zone_id: ZoneId, from: Vec2, to: Vec2) -> Vec2 {
        if zone_id == self.zone_id && from.is_finite() && to.is_finite() {
            self.layout.clamp_move(from, to)
        } else {
            to
        }
    }
}

pub(super) fn same_layout(a: &DungeonLayout, b: &DungeonLayout) -> bool {
    a.corridors.len() == b.corridors.len()
        && a.rooms.len() == b.rooms.len()
        && a.corridors
            .iter()
            .zip(&b.corridors)
            .all(|(a, b)| a.half_width == b.half_width && a.points == b.points)
        && a.rooms
            .iter()
            .zip(&b.rooms)
            .all(|(a, b)| a.x == b.x && a.y == b.y && a.radius == b.radius)
}

#[derive(Clone, Copy)]
pub(crate) struct DungeonTheme {
    pub floor: &'static str,
    pub rim: &'static str,
    pub floor_metres: f32,
    pub rim_height: f32,
    pub footstep: u32,
    pub music: &'static str,
}

// Surface subset of instance-map-themes.js. These are native DDS assets, not
// complete zone exports. Scenery, lights and minimaps are independent of this.
impl DungeonTheme {
    pub(crate) fn for_zone(id: u16) -> Option<Self> {
        #[rustfmt::skip]
        let (floor, rim, floor_metres, rim_height, footstep, music) = match id {
            301 => ("JUNON/JG/T001_01", "JUNON/JG/T025_01", 7.0, 1.1, 2, "JUNON_ADVPLAINS"),
            302 => ("JUNON/JZP/T251_01", "JUNON/JZP/T254_01", 9.0, 2.1, 4, "PYRAMID01_JUNON"),
            303 => ("JUNON/JZ/T101_01", "JUNON/JZ/T102_01", 7.0, 1.6, 4, "DUNGEON_JUNON"),
            304 => ("LUNAR/LP/T102_01", "LUNAR/LP/T104_01", 9.0, 1.9, 3, "LUNAR_FIELD01"),
            305 => ("LUNAR/LP/T104_01", "LUNAR/LP/T105_01", 12.0, 0.55, 3, "LUNAR_FIELD02"),
            306 => ("LUNAR/LZ/T112_01", "LUNAR/LZ/T111_01", 9.0, 1.6, 4, "LUNAR_DUNGEON"),
            307 => ("JUNON/JD/T018_01", "JUNON/JD/T017_01", 9.0, 1.2, 4, "CANYON01_JUNON"),
            308 => ("ELDEON/EJ/T207_01", "ELDEON/EJ/T202_01", 8.0, 0.65, 4, "PLAIN01_ELDEON"),
            309 => ("LUNAR/LP/T105_01", "LUNAR/LZ/T111_01", 9.0, 1.05, 4, "LUNAR_DUNGEON"),
            310 => ("3DDATA/JUNON/VILLAGE/M_WOODTILE01/M_WOODTILE01", "ELDEON/EJ/T209_01", 6.0, 0.66, 4, "PLAIN02_ELDEON"),
            311 => ("ELDEON/EJ/T204_01", "ELDEON/EJ/T202_01", 8.0, 0.85, 4, "PLAIN05_ELDEON"),
            312 => ("JUNON/JD/T018_01", "ELDEON/EZ/T202_01", 8.0, 1.25, 1, "PLAIN04_ELDEON"),
            313 => ("ELDEON/EJ/T202_01", "ELDEON/EJ/T204_01", 8.0, 0.36, 4, "PLAIN01_ELDEON"),
            314 => ("JUNON/JG/T029_01", "ELDEON/ECL/T203_01", 9.0, 1.55, 4, "ELDEONCF"),
            315 => ("ELDEON/EJ/T202_01", "ELDEON/ECL/T202_01", 9.0, 0.82, 4, "HYPERTHREAD"),
            316 => ("LUNAR/LP/T105_01", "LUNAR/LZ/T111_01", 9.0, 0.90, 4, "LUNAR_FIELD02"),
            317 => ("JUNON/JG/T029_01", "JUNON/JG/T025_01", 8.0, 1.35, 4, "PLAIN03_ELDEON"),
            318 => ("LUNAR/LZ/T112_01", "LUNAR/LP/T104_01", 11.0, 0.65, 4, "TOWN01_LUNAR"),
            401 => ("JUNON/JG/T029_01", "JUNON/JG/T025_01", 12.0, 0.78, 4, "LUNAR_FIELD02"),
            402 => ("JUNON/JD/T016_01", "JUNON/JD/T018_01", 8.0, 1.45, 1, "BGM_FEDION"),
            403 => ("JUNON/JZP/T254_01", "JUNON/JZP/T251_01", 12.0, 0.90, 1, "GEB_DESERT"),
            404 => ("LUNAR/LP/T106_01", "LUNAR/LP/T105_01", 12.0, 0.48, 3, "LUNAR_FIELD01"),
            405 => ("JUNON/JD/S001_01", "ELDEON/ECL/T201_01", 10.0, 1.25, 4, "ELDEONCF"),
            406 => ("ELDEON/EJ/T202_01", "ELDEON/ECL/T202_01", 10.0, 0.64, 4, "HYPERTHREAD"),
            407 => ("LUNAR/LP/T104_01", "LUNAR/LP/T105_01", 14.0, 0.52, 4, "LUNAR_FIELD01"),
            408 => ("LUNAR/LZ/T112_01", "LUNAR/LZ/T114_01", 16.0, 0.74, 4, "LUNAR_DUNGEON"),
            409 => ("JUNON/JG/T029_01", "ELDEON/EJ/T202_01", 12.0, 0.64, 4, "ELDEONCF"),
            _ => return None,
        };
        Some(Self {
            floor,
            rim,
            floor_metres,
            rim_height,
            footstep,
            music,
        })
    }
}

pub(super) fn read_surface_texture(vfs: &VirtualFilesystem, tile: &str) -> Result<Image> {
    let path = if tile.starts_with("3DDATA/") {
        format!("{tile}.DDS")
    } else {
        format!("3DDATA/TERRAIN/TILES/{tile}.DDS")
    };
    let file = vfs
        .open_file(&path)
        .with_context(|| format!("missing dungeon texture {path}"))?;
    let bytes = match &file {
        VfsFile::Buffer(bytes) => bytes.as_slice(),
        VfsFile::View(bytes) => *bytes,
    };
    let mut image = Image::from_buffer(
        bytes,
        ImageType::Extension("dds"),
        CompressedImageFormats::BC,
        true,
    )
    .with_context(|| format!("invalid dungeon texture {path}"))?;
    // Keep repeating samplers local to these surfaces; world tiles use clamp.
    let mut sampler = ImageSampler::linear_descriptor();
    sampler.address_mode_u = AddressMode::Repeat;
    sampler.address_mode_v = AddressMode::Repeat;
    image.sampler_descriptor = ImageSampler::Descriptor(sampler);
    Ok(image)
}

#[derive(Clone, Copy)]
struct Capsule {
    a: Vec2,
    delta: Vec2,
    length_squared: f32,
    radius: f32,
}

impl Capsule {
    fn distance_outside(self, p: Vec2) -> f32 {
        let closest = if self.length_squared <= f32::EPSILON {
            self.a
        } else {
            self.a
                + self.delta * ((p - self.a).dot(self.delta) / self.length_squared).clamp(0.0, 1.0)
        };
        p.distance(closest) - self.radius
    }
}

struct FloorPlan {
    shapes: Vec<Capsule>,
    min: Vec2,
    width: usize,
    height: usize,
}

impl FloorPlan {
    fn new(layout: &DungeonLayout) -> Result<Self> {
        let mut min = Vec2::splat(f32::INFINITY);
        let mut max = Vec2::splat(f32::NEG_INFINITY);
        let mut shapes = Vec::new();
        let mut include = |a: Vec2, b: Vec2, radius: f32| -> Result<()> {
            ensure!(
                a.is_finite() && b.is_finite() && radius.is_finite() && radius > 0.0,
                "Layout has non-finite coordinates or a non-positive radius/width"
            );
            ensure!(radius >= STEP_CM, "Layout radius or corridor half-width is below native mesh resolution ({STEP_CM} cm)");
            // Tessellate in local cm, the fence itself still uses the original layout.
            let a = a - Vec2::splat(ORIGIN_CM);
            let b = b - Vec2::splat(ORIGIN_CM);
            min = min.min(a.min(b) - Vec2::splat(radius));
            max = max.max(a.max(b) + Vec2::splat(radius));
            let delta = b - a;
            shapes.push(Capsule {
                a,
                delta,
                length_squared: delta.length_squared(),
                radius,
            });
            ensure!(shapes.len() <= MAX_SHAPES, "Layout has too many shapes");
            Ok(())
        };
        for room in &layout.rooms {
            let center = Vec2::new(room.x, room.y);
            include(center, center, room.radius)?;
        }
        for corridor in &layout.corridors {
            ensure!(
                corridor.points.len() >= 2,
                "Layout corridor has fewer than two points"
            );
            for segment in corridor.points.windows(2) {
                include(segment[0].into(), segment[1].into(), corridor.half_width)?;
            }
        }
        ensure!(!shapes.is_empty(), "Layout has no rooms or corridors");
        ensure!(
            min.abs().max(max.abs()).max_element() <= ORIGIN_CM,
            "Layout is outside the supported instance-map coordinate range"
        );
        let padding = Vec2::splat(STEP_CM + LIP_CM);
        let min = ((min - padding) / STEP_CM).floor() * STEP_CM;
        let size = ((max + padding - min) / STEP_CM).ceil() + Vec2::ONE;
        let (width, height) = (size.x as usize, size.y as usize);
        ensure!(
            width.saturating_mul(height) <= MAX_SAMPLES,
            "Layout exceeds the tessellation budget"
        );
        Ok(Self {
            shapes,
            min,
            width,
            height,
        })
    }

    fn sample(&self, p: Vec2) -> Sample {
        let distance = self
            .shapes
            .iter()
            .map(|shape| shape.distance_outside(p))
            .fold(f32::INFINITY, f32::min);
        Sample {
            p,
            distance: distance - LIP_CM,
        }
    }
}

#[derive(Clone, Copy)]
struct Sample {
    p: Vec2,
    distance: f32,
}

#[derive(Default)]
pub(super) struct Surface {
    positions: Vec<Vec3>,
    uv: Vec<[f32; 2]>,
}

impl Surface {
    fn push(&mut self, positions: [Vec3; 3], uv: [[f32; 2]; 3]) {
        if (positions[1] - positions[0])
            .cross(positions[2] - positions[0])
            .length_squared()
            > 1e-12
        {
            self.positions.extend(positions);
            self.uv.extend(uv);
        }
    }

    pub(super) fn into_mesh_and_collider(self) -> (Mesh, Collider) {
        let mut mesh = Mesh::new(PrimitiveTopology::TriangleList);
        let indices = (0..self.positions.len() as u32)
            .step_by(3)
            .map(|i| [i, i + 1, i + 2])
            .collect();
        mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION, self.positions.clone());
        mesh.insert_attribute(Mesh::ATTRIBUTE_UV_0, self.uv);
        mesh.compute_flat_normals();
        (mesh, Collider::trimesh(self.positions, indices))
    }
}

#[derive(Default)]
pub(super) struct DungeonGeometry {
    pub floor: Surface,
    pub rim: Surface,
}

impl DungeonGeometry {
    pub(super) fn build(layout: &DungeonLayout, theme: DungeonTheme) -> Result<Self> {
        let plan = FloorPlan::new(layout)?;
        let mut grid = Vec::with_capacity(plan.width * plan.height);
        for y in 0..plan.height {
            for x in 0..plan.width {
                grid.push(plan.sample(plan.min + Vec2::new(x as f32, y as f32) * STEP_CM));
            }
        }

        let mut geometry = Self::default();
        for y in 0..plan.height - 1 {
            for x in 0..plan.width - 1 {
                let i = y * plan.width + x;
                let a = grid[i];
                let b = grid[i + 1];
                let c = grid[i + plan.width + 1];
                let d = grid[i + plan.width];
                geometry.clip([a, b, c], theme);
                geometry.clip([a, c, d], theme);
            }
        }
        ensure!(
            !geometry.floor.positions.is_empty() && !geometry.rim.positions.is_empty(),
            "Layout has no tessellated floor or rim"
        );
        Ok(geometry)
    }

    // Marching triangles over the union, as in instance-map-surface.js.
    // Sharing the cut between floor and rim leaves openings at room joins.
    fn clip(&mut self, triangle: [Sample; 3], theme: DungeonTheme) {
        let mut polygon = ArrayVec::<Vec2, 4>::new();
        let mut edge = ArrayVec::<Vec2, 2>::new();
        let mut prev = triangle[2];
        for sample in triangle {
            let inside = sample.distance <= 0.0;
            if inside != (prev.distance <= 0.0) {
                let cut = prev
                    .p
                    .lerp(sample.p, prev.distance / (prev.distance - sample.distance));
                polygon.push(cut);
                edge.push(cut);
            }
            if inside {
                polygon.push(sample.p);
            }
            prev = sample;
        }
        let at = |p: Vec2, height| Vec3::new(p.x / 100.0, height, -p.y / 100.0);
        for i in 1..polygon.len().saturating_sub(1) {
            let triangle = [polygon[0], polygon[i], polygon[i + 1]];
            self.floor.push(
                triangle.map(|p| at(p, 0.0)),
                triangle.map(|p| (p / (100.0 * theme.floor_metres)).to_array()),
            );
        }
        if let [a, b] = edge.as_slice() {
            let (a, b) = (*a, *b);
            let (a0, b0) = (at(a, 0.0), at(b, 0.0));
            let (a1, b1) = (at(a, theme.rim_height), at(b, theme.rim_height));
            let uv = |p: Vec3| [(p.x - p.z) / 7.0, p.y / 6.0];
            self.rim.push([a0, b0, b1], [uv(a0), uv(b0), uv(b1)]);
            self.rim.push([a0, b1, a1], [uv(a0), uv(b1), uv(a1)]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client_catalogs::packaged_dungeon_maps;
    use bevy::math::Quat;
    use rose_data::DungeonRoom;
    use rose_file_readers::HostFilesystemDevice;
    use serde::Deserialize;
    use std::path::Path;

    #[derive(Deserialize)]
    struct ServerCatalog {
        dungeons: Vec<ServerMap>,
    }

    #[derive(Deserialize)]
    struct ServerMap {
        id: u16,
        map_zone: u16,
        entrance: Point,
        bosses: Vec<Point>,
        layout: DungeonLayout,
    }

    #[derive(Deserialize)]
    struct Point {
        x: f32,
        y: f32,
    }

    #[test]
    #[ignore = "requires the extracted assets under rosebrowser/client/data"]
    fn dungeon_maps_assets_headless() -> Result<()> {
        let server: ServerCatalog = serde_json::from_str(include_str!(
            "../../../rose-offline/rose-data-json/content/dungeons.json"
        ))?;
        let maps = packaged_dungeon_maps()?;
        assert_eq!(
            maps.keys().copied().collect::<Vec<_>>(),
            (301..=318).chain(401..=409).collect::<Vec<_>>()
        );
        assert_eq!(server.dungeons.len(), maps.len());
        let vfs = VirtualFilesystem::new(vec![Box::new(HostFilesystemDevice::new(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../rosebrowser/client/data"),
        ))]);
        for entry in server.dungeons {
            let id = entry.map_zone;
            let map = maps.get(&id).with_context(|| format!("map {id}"))?;
            assert_eq!(map.dungeon_id, entry.id);
            assert!(
                same_layout(&map.layout, &entry.layout),
                "map {id}: export differs from server"
            );
            map.bind_layout(entry.id, &entry.layout)?;
            for tile in [map.theme.floor, map.theme.rim] {
                let image = read_surface_texture(&vfs, tile)?;
                let size = image.texture_descriptor.size;
                assert!(
                    size.width > 0 && size.height > 0 && !image.data.is_empty(),
                    "map {id}: {tile}"
                );
            }
            assert!(vfs.exists(&format!("SOUND/BGM/{}.OGG", map.theme.music)));

            let geometry = DungeonGeometry::build(&map.layout, map.theme)
                .with_context(|| format!("map {id}"))?;
            let (floor_mesh, floor) = geometry.floor.into_mesh_and_collider();
            let (rim_mesh, rim) = geometry.rim.into_mesh_and_collider();
            assert!(floor_mesh.count_vertices() > 0 && rim_mesh.count_vertices() > 0);
            let floor_at = |x: f32, y: f32| {
                floor.cast_ray(
                    MAP_TRANSLATION,
                    Quat::IDENTITY,
                    Vec3::new(x / 100.0, 5.0, -y / 100.0),
                    -Vec3::Y,
                    10.0,
                    false,
                )
            };
            let start = Vec2::new(entry.entrance.x, entry.entrance.y);
            let has_flat_floor = |x, y| floor_at(x, y).is_some_and(|hit| (hit - 5.0).abs() < 1e-4);
            for p in std::iter::once(&entry.entrance).chain(&entry.bosses) {
                assert!(
                    has_flat_floor(p.x, p.y),
                    "map {id}: no floor at ({}, {})",
                    p.x,
                    p.y
                );
            }
            for corridor in &map.layout.corridors {
                for pair in corridor.points.windows(2) {
                    let mid = (Vec2::from(pair[0]) + Vec2::from(pair[1])) * 0.5;
                    assert!(has_flat_floor(mid.x, mid.y), "map {id}: gap in corridor");
                }
            }
            let outside = Vec2::new(start.x + 100_000.0, start.y);
            assert_eq!(
                floor_at(outside.x, outside.y),
                None,
                "map {id}: floor outside map"
            );
            assert!(
                rim.cast_ray(
                    MAP_TRANSLATION,
                    Quat::IDENTITY,
                    Vec3::new(
                        start.x / 100.0,
                        map.theme.rim_height * 0.5,
                        -start.y / 100.0
                    ),
                    Vec3::X,
                    1000.0,
                    false
                )
                .is_some(),
                "map {id}: missing perimeter collider"
            );

            let expected = entry.layout.clamp_move(start, outside);
            let active = ActiveDungeonLayout {
                zone_id: map.zone_id,
                dungeon_id: entry.id,
                layout: map.layout.clone(),
            };
            assert_ne!(expected, outside);
            assert_eq!(active.clamp_move(map.zone_id, start, outside), expected);
        }
        Ok(())
    }

    #[test]
    fn dungeon_maps_reject_unbound_and_unrenderable_layouts() -> Result<()> {
        let map = &packaged_dungeon_maps()?[&301];
        assert!(map.bind_layout(2, &map.layout).is_err());
        assert!(map
            .bind_layout(map.dungeon_id, &DungeonLayout::default())
            .is_err());
        let mut layout = DungeonLayout {
            rooms: vec![DungeonRoom {
                x: ORIGIN_CM,
                y: ORIGIN_CM,
                radius: 5_000.0,
            }],
            corridors: Vec::new(),
        };
        map.bind_layout(map.dungeon_id, &layout)?;
        assert!(!same_layout(&map.layout, &layout));
        assert!(DungeonGeometry::build(&layout, map.theme).is_ok());
        layout.rooms[0].radius = 250_000.0;
        assert!(DungeonGeometry::build(&layout, map.theme).is_err());
        layout.rooms[0].radius = f32::NAN;
        assert!(DungeonGeometry::build(&layout, map.theme).is_err());
        Ok(())
    }
}
