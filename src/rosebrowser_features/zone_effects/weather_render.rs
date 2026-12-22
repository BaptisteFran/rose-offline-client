use bevy::{
    ecs::system::SystemParam,
    pbr::{FogFalloff, FogSettings, NotShadowCaster, NotShadowReceiver},
    prelude::*,
    render::{
        mesh::{PrimitiveTopology, VertexAttributeValues},
        view::NoFrustumCulling,
    },
};
use rand::Rng;

use super::weather::{Frame, Kind};
use crate::{
    components::PlayerCharacter,
    effect_loader::spawn_effect,
    render::{EffectMeshMaterial, ParticleMaterial, ZoneLighting},
    resources::{VfsResource, ZoneTime, ZoneTimeState},
};

const DROP_COUNT: usize = 384;
const HALF_WIDTH: f32 = 20.0;
const BOTTOM: f32 = -6.0;
const HEIGHT: f32 = 24.0;
const FALL_SPEED: f32 = 18.0;
const STREAK_LENGTH: f32 = 1.1;
const WIND_SLOPE: f32 = 0.18;

#[derive(Component)]
pub(super) struct WeatherEmitter;

#[derive(SystemParam)]
pub(super) struct WeatherAssets<'w> {
    pub(super) vfs: Res<'w, VfsResource>,
    asset_server: Res<'w, AssetServer>,
    particles: ResMut<'w, Assets<ParticleMaterial>>,
    effects: ResMut<'w, Assets<EffectMeshMaterial>>,
    meshes: ResMut<'w, Assets<Mesh>>,
    materials: ResMut<'w, Assets<StandardMaterial>>,
}

#[derive(Default)]
pub(super) struct Precipitation {
    emitter: Option<Emitter>,
    eft_unavailable: bool,
}

struct Emitter {
    entity: Entity,
    rain: Option<Rain>,
}

impl Precipitation {
    pub(super) fn clear_emitter(&mut self, commands: &mut Commands) {
        if let Some(emitter) = self.emitter.take() {
            if let Some(entity) = commands.get_entity(emitter.entity) {
                entity.despawn_recursive();
            }
        }
    }

    pub(super) fn update(
        &mut self,
        commands: &mut Commands,
        emitters: &mut Query<&mut Transform, (With<WeatherEmitter>, Without<PlayerCharacter>)>,
        assets: &mut WeatherAssets,
        position: Vec3,
        kind: Kind,
        amount: f32,
        delta: f32,
    ) {
        let count = (DROP_COUNT as f32 * amount) as usize;
        if amount <= 0.0 || (kind == Kind::Rain && count == 0) {
            self.clear_emitter(commands);
            return;
        }
        if let Some(emitter) = &mut self.emitter {
            if let Ok(mut transform) = emitters.get_mut(emitter.entity) {
                transform.translation = position;
                if let Some(rain) = &mut emitter.rain {
                    rain.update(assets, count, amount, delta);
                }
                return;
            }
            self.clear_emitter(commands);
        }

        let transform = Transform::from_translation(position);
        let global_transform = GlobalTransform::from(transform);
        if let Some(path) = kind.effect_path() {
            if self.eft_unavailable {
                return;
            }
            // Stock weather EFTs already batch the looping particles. Own a
            // single root without inheriting the avatar's heading or mount.
            match spawn_effect(
                &assets.vfs.vfs,
                commands,
                &assets.asset_server,
                &mut assets.particles,
                &mut assets.effects,
                path.into(),
                true,
                None,
            ) {
                Some(entity) => {
                    commands
                        .entity(entity)
                        .insert((WeatherEmitter, transform, global_transform));
                    self.emitter = Some(Emitter { entity, rain: None });
                }
                None => {
                    self.eft_unavailable = true;
                    log::warn!("Zone weather effect unavailable: {path}");
                }
            }
        } else {
            let rain = Rain::new(assets, count, amount);
            let entity = commands
                .spawn((
                    Name::new("Zone rain"),
                    WeatherEmitter,
                    PbrBundle {
                        mesh: rain.mesh.clone(),
                        material: rain.material.clone(),
                        transform,
                        global_transform,
                        ..default()
                    },
                    NoFrustumCulling,
                    NotShadowCaster,
                    NotShadowReceiver,
                ))
                .id();
            self.emitter = Some(Emitter {
                entity,
                rain: Some(rain),
            });
        }
    }
}

struct Rain {
    drops: Vec<Vec3>,
    mesh: Handle<Mesh>,
    material: Handle<StandardMaterial>,
}

impl Rain {
    fn new(assets: &mut WeatherAssets, count: usize, amount: f32) -> Self {
        let mut rng = rand::thread_rng();
        // One batch in native Y-up metres, with positive X wind as on web.
        let drops: Vec<_> = (0..DROP_COUNT)
            .map(|_| {
                let height = rng.gen_range(BOTTOM..BOTTOM + HEIGHT);
                random_drop(&mut rng, height)
            })
            .collect();
        let mut mesh = Mesh::new(PrimitiveTopology::LineList);
        mesh.insert_attribute(
            Mesh::ATTRIBUTE_POSITION,
            Vec::<[f32; 3]>::with_capacity(2 * DROP_COUNT),
        );
        mesh.insert_attribute(
            Mesh::ATTRIBUTE_NORMAL,
            Vec::<[f32; 3]>::with_capacity(2 * DROP_COUNT),
        );
        write_streaks(&mut mesh, &drops[..count]);
        Self {
            drops,
            mesh: assets.meshes.add(mesh),
            material: assets.materials.add(StandardMaterial {
                base_color: rain_color(amount),
                unlit: true,
                fog_enabled: false,
                alpha_mode: AlphaMode::Blend,
                ..default()
            }),
        }
    }

    fn update(&mut self, assets: &mut WeatherAssets, count: usize, amount: f32, delta: f32) {
        let fall = if delta.is_finite() {
            (delta.max(0.0) % (HEIGHT / FALL_SPEED)) * FALL_SPEED
        } else {
            0.0
        };
        let mut rng = rand::thread_rng();
        for drop in &mut self.drops[..count] {
            drop.y -= fall;
            if drop.y < BOTTOM {
                *drop = random_drop(&mut rng, drop.y + HEIGHT);
            } else {
                drop.x += fall * WIND_SLOPE;
                if drop.x > HALF_WIDTH {
                    drop.x -= 2.0 * HALF_WIDTH;
                }
            }
        }
        if let Some(mesh) = assets.meshes.get_mut(&self.mesh) {
            write_streaks(mesh, &self.drops[..count]);
        }
        let color = rain_color(amount);
        if assets
            .materials
            .get(&self.material)
            .is_some_and(|material| material.base_color != color)
        {
            if let Some(material) = assets.materials.get_mut(&self.material) {
                material.base_color = color;
            }
        }
    }
}

fn random_drop(rng: &mut impl Rng, y: f32) -> Vec3 {
    Vec3::new(
        rng.gen_range(-HALF_WIDTH..HALF_WIDTH),
        y,
        rng.gen_range(-HALF_WIDTH..HALF_WIDTH),
    )
}

fn write_streaks(mesh: &mut Mesh, drops: &[Vec3]) {
    let Some(VertexAttributeValues::Float32x3(positions)) =
        mesh.attribute_mut(Mesh::ATTRIBUTE_POSITION)
    else {
        return;
    };
    let streak = Vec3::new(-STREAK_LENGTH * WIND_SLOPE, STREAK_LENGTH, 0.0);
    positions.clear();
    positions.extend(
        drops
            .iter()
            .flat_map(|&drop| [drop.to_array(), (drop + streak).to_array()]),
    );
    if let Some(VertexAttributeValues::Float32x3(normals)) =
        mesh.attribute_mut(Mesh::ATTRIBUTE_NORMAL)
    {
        normals.resize(drops.len() * 2, Vec3::Y.to_array());
    }
}

fn rain_color(amount: f32) -> Color {
    let mut color = Color::rgb_u8(0xbf, 0xd2, 0xeb);
    color.set_a(0.55 * amount.sqrt());
    color
}

#[derive(Default, Resource)]
pub(super) struct Atmosphere {
    baseline: Option<LightingBase>,
    camera_fog: Option<(Entity, Option<FogSettings>)>,
}

struct LightingBase {
    map: Vec3,
    ambient: Vec3,
    diffuse: Vec3,
    fog: Vec3,
    density: f32,
}

// Layer the weather over the current native day/night lighting without
// compounding it or restoring an old zone's palette over the next zone's.
pub(super) fn restore_lighting(
    mut atmosphere: ResMut<Atmosphere>,
    lighting: Option<ResMut<ZoneLighting>>,
) {
    if let Some((base, mut lighting)) = atmosphere.baseline.take().zip(lighting) {
        lighting.map_ambient_color = base.map;
        lighting.character_ambient_color = base.ambient;
        lighting.character_diffuse_color = base.diffuse;
        lighting.fog_color = base.fog;
        lighting.fog_density = base.density;
    }
}

impl Atmosphere {
    pub(super) fn update(
        &mut self,
        commands: &mut Commands,
        frame: Option<(Frame, bool)>,
        lighting: Option<&mut ZoneLighting>,
        time: Option<&ZoneTime>,
        cameras: &mut Query<(Entity, Option<&mut FogSettings>), With<Camera3d>>,
    ) {
        let Some((frame, instance)) = frame else {
            self.restore_fog(commands);
            return;
        };
        let night = if instance { 0.0 } else { night_ratio(time) };
        let tint = linear_rgb([0x67, 0x7a, 0x8c])
            .lerp(linear_rgb([0x30, 0x3e, 0x55]), night)
            .lerp(linear_rgb([0xa6, 0xb8, 0xce]), 0.45 * frame.flash);
        if let Some(lighting) = lighting {
            self.baseline = Some(LightingBase {
                map: lighting.map_ambient_color,
                ambient: lighting.character_ambient_color,
                diffuse: lighting.character_diffuse_color,
                fog: lighting.fog_color,
                density: lighting.fog_density,
            });
            let light = 1.0 - 0.30 * frame.amount + 0.70 * frame.flash;
            lighting.map_ambient_color *= light;
            lighting.character_ambient_color *= light;
            lighting.character_diffuse_color *= light;
            lighting.fog_color = lighting.fog_color.lerp(tint, frame.amount);
            // Native density also controls distance alpha/culling; don't loosen
            // fog on a map whose authored density is already stronger.
            lighting.fog_density += (0.008 - lighting.fog_density).max(0.0) * frame.amount;
        }
        // Generated instance floors are unlit StandardMaterial, not ROSE terrain.
        // Scope their haze to the world camera, leaving the preview camera alone.
        if let Some((entity, fog)) = instance.then(|| cameras.get_single_mut().ok()).flatten() {
            if self.camera_fog.as_ref().map(|(owner, _)| *owner) != Some(entity) {
                self.restore_fog(commands);
                self.camera_fog = Some((entity, fog.as_deref().cloned()));
            }
            let baseline = self.camera_fog.as_ref().and_then(|(_, fog)| fog.as_ref());
            let weather_fog = instance_fog(baseline, tint, frame.amount);
            if let Some(mut fog) = fog {
                *fog = weather_fog;
            } else {
                commands.entity(entity).insert(weather_fog);
            }
        } else {
            self.restore_fog(commands);
        }
    }

    fn restore_fog(&mut self, commands: &mut Commands) {
        if let Some((entity, previous)) = self.camera_fog.take() {
            if let Some(mut entity) = commands.get_entity(entity) {
                if let Some(previous) = previous {
                    entity.insert(previous);
                } else {
                    entity.remove::<FogSettings>();
                }
            }
        }
    }
}

fn instance_fog(base: Option<&FogSettings>, tint: Vec3, amount: f32) -> FogSettings {
    let mut fog = base.cloned().unwrap_or_else(|| FogSettings {
        color: Color::rgba_linear(tint.x, tint.y, tint.z, 0.0),
        falloff: FogFalloff::Linear {
            start: 20.0,
            end: 120.0,
        },
        ..default()
    });
    let [r, g, b, a] = fog.color.as_linear_rgba_f32();
    let color = Vec3::new(r, g, b).lerp(tint, amount);
    fog.color = Color::rgba_linear(color.x, color.y, color.z, a + (1.0 - a) * amount);
    if let FogFalloff::Linear { start, end } = &mut fog.falloff {
        let scale = 1.0 - 0.5 * amount;
        *start *= scale;
        *end *= scale;
    }
    fog
}

fn night_ratio(time: Option<&ZoneTime>) -> f32 {
    let Some(time) = time else { return 0.0 };
    let progress = if time.state_percent_complete.is_finite() {
        time.state_percent_complete.clamp(0.0, 1.0)
    } else {
        0.0
    };
    match time.state {
        ZoneTimeState::Morning => 1.0 - progress,
        ZoneTimeState::Day => 0.0,
        ZoneTimeState::Evening => progress,
        ZoneTimeState::Night => 1.0,
    }
}

fn linear_rgb([r, g, b]: [u8; 3]) -> Vec3 {
    let [r, g, b, _] = Color::rgb_u8(r, g, b).as_linear_rgba_f32();
    Vec3::new(r, g, b)
}
