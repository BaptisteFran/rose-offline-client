use bevy::{
    hierarchy::BuildChildren,
    math::{Quat, Vec3},
    prelude::{
        AssetServer, Assets, Commands, ComputedVisibility, Entity, GlobalTransform, Mesh,
        Transform, Visibility,
    },
    render::{
        primitives::Aabb,
        render_resource::{BlendFactor, BlendOperation},
        view::NoFrustumCulling,
    },
};
use rose_file_readers::{EftFile, EftMesh, EftParticle, PtlFile, VfsPath, VirtualFilesystem};

use crate::{
    animation::MeshAnimation,
    animation::{TransformAnimation, ZmoTextureAssetLoader},
    components::{Effect, EffectMesh, EffectParticle, ParticleSequence},
    render::{
        EffectMeshAnimationRenderState, EffectMeshMaterial, ParticleMaterial,
        ParticleRenderBillboardType, ParticleRenderData,
    },
    zms_asset_loader::ZmsNoSkinAssetLoader,
};

pub fn spawn_effect(
    vfs: &VirtualFilesystem,
    commands: &mut Commands,
    asset_server: &AssetServer,
    particle_materials: &mut Assets<ParticleMaterial>,
    effect_mesh_materials: &mut Assets<EffectMeshMaterial>,
    effect_path: VfsPath,
    manual_despawn: bool,
    effect_entity: Option<Entity>,
) -> Option<Entity> {
    spawn_effect_with_playback(
        vfs,
        commands,
        asset_server,
        particle_materials,
        effect_mesh_materials,
        effect_path,
        EffectPlayback::Regular {
            manual_despawn,
            root: effect_entity,
        },
    )
}

pub(crate) fn spawn_status_aura(
    vfs: &VirtualFilesystem,
    commands: &mut Commands,
    asset_server: &AssetServer,
    particle_materials: &mut Assets<ParticleMaterial>,
    effect_mesh_materials: &mut Assets<EffectMeshMaterial>,
    effect_path: VfsPath,
    root: Entity,
    trailing: bool,
) -> Option<Entity> {
    spawn_effect_with_playback(
        vfs,
        commands,
        asset_server,
        particle_materials,
        effect_mesh_materials,
        effect_path,
        EffectPlayback::StatusAura { root, trailing },
    )
}

enum EffectPlayback {
    Regular {
        manual_despawn: bool,
        root: Option<Entity>,
    },
    StatusAura {
        root: Entity,
        trailing: bool,
    },
}

fn spawn_effect_with_playback(
    vfs: &VirtualFilesystem,
    commands: &mut Commands,
    asset_server: &AssetServer,
    particle_materials: &mut Assets<ParticleMaterial>,
    effect_mesh_materials: &mut Assets<EffectMeshMaterial>,
    effect_path: VfsPath,
    playback: EffectPlayback,
) -> Option<Entity> {
    // TODO: We need caching to avoid loading from file every time
    let eft_file = vfs.read_file::<EftFile, _>(effect_path).ok()?;

    let (manual_despawn, effect_entity, aura_delays): (_, _, &[Option<f32>]) = match playback {
        EffectPlayback::Regular {
            manual_despawn,
            root,
        } => (manual_despawn, root, &[None]),
        EffectPlayback::StatusAura {
            root,
            trailing: false,
        } => (true, Some(root), &[Some(0.0)]),
        EffectPlayback::StatusAura {
            root,
            trailing: true,
        } => (true, Some(root), &[Some(0.0), Some(0.1), Some(0.2)]),
    };

    // Keep all copies under the same root so a status change removes them together.
    let mut child_entities =
        Vec::with_capacity((eft_file.particles.len() + eft_file.meshes.len()) * aura_delays.len());
    for &aura_delay in aura_delays {
        for eft_particle in &eft_file.particles {
            if let Some(particle_entity) = spawn_particle(
                vfs,
                commands,
                asset_server,
                particle_materials,
                eft_particle,
                aura_delay,
            ) {
                child_entities.push(particle_entity);
            }
        }

        for eft_mesh in &eft_file.meshes {
            if let Some(mesh_entity) =
                spawn_mesh(commands, asset_server, effect_mesh_materials, eft_mesh)
            {
                child_entities.push(mesh_entity);
            }
        }
    }

    // I do not think any .eft actually uses sound_file
    // TODO: eft_file.sound_file
    // TODO: eft_file.sound_repeat_count

    if let Some(effect_entity) = effect_entity {
        commands
            .entity(effect_entity)
            .insert(Effect::new(manual_despawn))
            .push_children(&child_entities);
        Some(effect_entity)
    } else {
        let root_entity = commands
            .spawn((
                Effect::new(manual_despawn),
                Transform::default(),
                GlobalTransform::default(),
                Visibility::default(),
                ComputedVisibility::default(),
            ))
            .push_children(&child_entities)
            .id();

        Some(root_entity)
    }
}

pub fn decode_blend_op(value: u32) -> BlendOperation {
    match value {
        1 => BlendOperation::Add,
        2 => BlendOperation::Subtract,
        3 => BlendOperation::ReverseSubtract,
        4 => BlendOperation::Min,
        5 => BlendOperation::Max,
        _ => BlendOperation::Add,
    }
}

pub fn decode_blend_factor(value: u32) -> BlendFactor {
    match value {
        1 => BlendFactor::Zero,
        2 => BlendFactor::One,
        3 => BlendFactor::Src,
        4 => BlendFactor::OneMinusSrc,
        5 => BlendFactor::SrcAlpha,
        6 => BlendFactor::OneMinusSrcAlpha,
        7 => BlendFactor::DstAlpha,
        8 => BlendFactor::OneMinusDstAlpha,
        9 => BlendFactor::Dst,
        10 => BlendFactor::OneMinusDst,
        11 => BlendFactor::SrcAlphaSaturated,
        _ => BlendFactor::Zero,
    }
}

fn spawn_mesh(
    commands: &mut Commands,
    asset_server: &AssetServer,
    effect_mesh_materials: &mut Assets<EffectMeshMaterial>,
    eft_mesh: &EftMesh,
) -> Option<Entity> {
    Some(
        commands
            .spawn((
                Transform::from_translation(
                    Vec3::new(
                        eft_mesh.position.x,
                        eft_mesh.position.z,
                        -eft_mesh.position.y,
                    ) / 100.0,
                )
                .with_rotation(
                    Quat::from_axis_angle(Vec3::Y, eft_mesh.yaw.to_radians())
                        * Quat::from_axis_angle(Vec3::X, eft_mesh.pitch.to_radians())
                        * Quat::from_axis_angle(Vec3::Z, eft_mesh.roll.to_radians()),
                ),
                GlobalTransform::default(),
                Visibility::default(),
                ComputedVisibility::default(),
            ))
            .with_children(|child_builder| {
                let mut entity_comands = child_builder.spawn((
                    EffectMesh {},
                    asset_server.load::<Mesh, _>(ZmsNoSkinAssetLoader::convert_path(
                        eft_mesh.mesh_file.path(),
                    )),
                    effect_mesh_materials.add(EffectMeshMaterial {
                        base_texture: Some(asset_server.load(eft_mesh.mesh_texture_file.path())),
                        alpha_enabled: eft_mesh.alpha_enabled,
                        alpha_test: eft_mesh.alpha_test_enabled,
                        two_sided: eft_mesh.two_sided,
                        z_test_enabled: eft_mesh.depth_test_enabled,
                        z_write_enabled: eft_mesh.depth_write_enabled,
                        src_blend_factor: decode_blend_factor(eft_mesh.src_blend_factor),
                        dst_blend_factor: decode_blend_factor(eft_mesh.dst_blend_factor),
                        blend_op: decode_blend_op(eft_mesh.blend_op),
                        animation_texture: eft_mesh.mesh_animation_file.as_ref().map(|path| {
                            asset_server.load(ZmoTextureAssetLoader::convert_path_texture(
                                path.path().to_str().unwrap(),
                            ))
                        }),
                    }),
                    Visibility::default(),
                    ComputedVisibility::default(),
                    Transform::default(),
                    GlobalTransform::default(),
                ));

                // TODO: eft_mesh.is_linked

                if let Some(mesh_animation_path) = &eft_mesh.mesh_animation_file {
                    let motion = asset_server.load(ZmoTextureAssetLoader::convert_path(
                        mesh_animation_path.path(),
                    ));
                    entity_comands.insert((
                        NoFrustumCulling, // AABB culling is broken for mesh animations
                        MeshAnimation::repeat(
                            motion,
                            if eft_mesh.repeat_count == 0 {
                                None
                            } else {
                                Some(eft_mesh.repeat_count as usize)
                            },
                        )
                        .with_start_delay(eft_mesh.start_delay as f32 / 1000.0),
                        EffectMeshAnimationRenderState::default(),
                    ));
                }

                if let Some(transform_animation_path) = &eft_mesh.animation_file {
                    let motion = asset_server.load(transform_animation_path.path());
                    entity_comands.insert((TransformAnimation::repeat(
                        motion,
                        if eft_mesh.animation_repeat_count == 0 {
                            None
                        } else {
                            Some(eft_mesh.animation_repeat_count as usize)
                        },
                    ),));
                }
            })
            .id(),
    )
}

fn spawn_particle(
    vfs: &VirtualFilesystem,
    commands: &mut Commands,
    asset_server: &AssetServer,
    particle_materials: &mut Assets<ParticleMaterial>,
    eft_particle: &EftParticle,
    aura_delay: Option<f32>,
) -> Option<Entity> {
    let ptl_file = vfs
        .read_file::<PtlFile, _>(&eft_particle.particle_file)
        .ok()?;
    let start_delay = eft_particle.start_delay as f32 / 1000.0 + aura_delay.unwrap_or(0.0);

    // TODO: eft_particle.is_linked

    Some(
        commands
            .spawn((
                Transform::from_translation(
                    Vec3::new(
                        eft_particle.position.x,
                        eft_particle.position.z,
                        -eft_particle.position.y,
                    ) / 100.0,
                )
                .with_rotation(
                    Quat::from_axis_angle(Vec3::Y, eft_particle.yaw.to_radians())
                        * Quat::from_axis_angle(Vec3::X, eft_particle.pitch.to_radians())
                        * Quat::from_axis_angle(Vec3::Z, eft_particle.roll.to_radians()),
                ),
                GlobalTransform::default(),
                Visibility::default(),
                ComputedVisibility::default(),
            ))
            .with_children(|child_builder| {
                for sequence in ptl_file.sequences {
                    let render_data = ParticleRenderData::new(
                        sequence.num_particles as usize,
                        sequence.blend_op as u8,
                        sequence.src_blend_mode as u8,
                        sequence.dst_blend_mode as u8,
                        match sequence.align_type {
                            0 => ParticleRenderBillboardType::Full,
                            1 => ParticleRenderBillboardType::None,
                            2 => ParticleRenderBillboardType::YAxis,
                            _ => ParticleRenderBillboardType::Full,
                        },
                    );
                    let material = particle_materials.add(ParticleMaterial {
                        texture: asset_server.load(sequence.texture_path.path()),
                    });
                    let sequence = ParticleSequence::from(sequence).with_start_delay(start_delay);

                    let mut entity_comands = child_builder.spawn((
                        EffectParticle {},
                        render_data,
                        material,
                        sequence,
                        Transform::default(),
                        GlobalTransform::default(),
                        Aabb::default(),
                        Visibility::default(),
                        ComputedVisibility::default(),
                        NoFrustumCulling, // AABB culling is broken for particles
                    ));

                    if let Some(transform_animation_path) = &eft_particle.animation_file {
                        let motion = asset_server.load(transform_animation_path.path());
                        let mut animation = TransformAnimation::repeat(
                            motion,
                            if eft_particle.animation_repeat_count == 0 {
                                None
                            } else {
                                Some(eft_particle.animation_repeat_count as usize)
                            },
                        );
                        if aura_delay.is_some() {
                            // Emission alone would leave all the orbits in phase.
                            animation.set_start_delay(start_delay);
                        }
                        entity_comands.insert(animation);
                    }
                }
            })
            .id(),
    )
}

#[cfg(test)]
mod tests {
    use std::{sync::Arc, time::Duration};

    use bevy::prelude::{
        AddAsset, App, AssetPlugin, Children, Image, Res, ResMut, SpatialBundle, Startup,
        TaskPoolPlugin, Time, TransformPlugin, Update,
    };
    use rose_file_readers::{VfsError, VfsFile, VirtualFilesystemDevice};

    use super::*;
    use crate::{animation::ZmoAsset, systems::particle_sequence_system, vfs_asset_io::VfsAssetIo};

    const TEST_EFT: &str = "AURA_TEST.EFT";
    const TEST_PTL: &str = "AURA_TEST.PTL";

    struct AuraFiles {
        eft: Vec<u8>,
        ptl: Vec<u8>,
    }

    impl AuraFiles {
        fn new() -> Self {
            fn words(bytes: &mut Vec<u8>, values: impl IntoIterator<Item = u32>) {
                bytes.extend(values.into_iter().flat_map(u32::to_le_bytes));
            }
            fn string(bytes: &mut Vec<u8>, value: &str) {
                words(bytes, [value.len() as u32]);
                bytes.extend(value.as_bytes());
            }

            let mut eft = Vec::new();
            // One particle group with an authored position and a 50 ms lead-in.
            words(&mut eft, [0, 0, 0, 0, 1, 0, 0, 0]);
            string(&mut eft, TEST_PTL);
            words(&mut eft, [1]);
            string(&mut eft, "AURA_TEST.ZMO");
            words(&mut eft, [0, 0, 50.0f32.to_bits(), 0, 0, 0, 0, 0, 0, 50, 1]);
            // One mesh group with no animation and a different authored position.
            words(&mut eft, [1, 0, 0, 0]);
            string(&mut eft, "AURA_TEST.ZMS");
            words(&mut eft, [0]);
            string(&mut eft, "AURA_TEST.DDS");
            words(&mut eft, [1, 0, 0, 1, 0, 5, 6, 1, 0, 0, 0, 0]);
            words(&mut eft, [25.0f32.to_bits(), 0, 0, 0, 0, 0, 0, 0, 0, 1]);

            let mut ptl = Vec::new();
            let life = 4.0f32.to_bits();
            let rate = 200.0f32.to_bits();
            words(&mut ptl, [1, 0, life, life, rate, rate, 0]);
            words(&mut ptl, [0; 6]); // Spawn direction.
            let radius = [20.0f32.to_bits(), 0, 0];
            words(&mut ptl, radius.into_iter().chain(radius));
            words(&mut ptl, [0; 6]); // Gravity.
            string(&mut ptl, "AURA_TEST.DDS");
            words(&mut ptl, [1, 0, 2, 1, 1, 0, 6, 5, 1, 0]);
            Self { eft, ptl }
        }
    }

    impl VirtualFilesystemDevice for AuraFiles {
        fn open_file(&self, path: &VfsPath) -> anyhow::Result<VfsFile<'_>> {
            match path.path().to_str() {
                Some(TEST_EFT) => Ok(VfsFile::View(&self.eft)),
                Some(TEST_PTL) => Ok(VfsFile::View(&self.ptl)),
                _ => Err(VfsError::FileNotFound(path.path().into()).into()),
            }
        }

        fn exists(&self, path: &VfsPath) -> bool {
            matches!(path.path().to_str(), Some(TEST_EFT | TEST_PTL))
        }
    }

    #[test]
    fn status_aura_staggers_emission_and_motion_at_authored_sprite_size() {
        let vfs = Arc::new(VirtualFilesystem::new(vec![Box::new(AuraFiles::new())]));
        let mut app = App::new();
        app.insert_resource(AssetServer::new(VfsAssetIo::new(vfs.clone())))
            .add_plugins((
                TaskPoolPlugin::default(),
                AssetPlugin::default(),
                TransformPlugin,
            ))
            .add_asset::<ParticleMaterial>()
            .add_asset::<EffectMeshMaterial>()
            .add_asset::<Image>()
            .add_asset::<Mesh>()
            .add_asset::<ZmoAsset>()
            .init_resource::<Time>()
            .add_systems(Update, particle_sequence_system);
        let roots: [Entity; 3] =
            std::array::from_fn(|_| app.world.spawn(SpatialBundle::default()).id());
        app.add_systems(
            Startup,
            move |mut commands: Commands,
                  server: Res<AssetServer>,
                  mut particles: ResMut<Assets<ParticleMaterial>>,
                  mut meshes: ResMut<Assets<EffectMeshMaterial>>| {
                spawn_effect(
                    &vfs,
                    &mut commands,
                    &server,
                    &mut particles,
                    &mut meshes,
                    TEST_EFT.into(),
                    false,
                    Some(roots[0]),
                )
                .unwrap();
                for (root, trailing) in [(roots[1], false), (roots[2], true)] {
                    spawn_status_aura(
                        &vfs,
                        &mut commands,
                        &server,
                        &mut particles,
                        &mut meshes,
                        TEST_EFT.into(),
                        root,
                        trailing,
                    )
                    .unwrap();
                }
            },
        );
        app.update();

        let mut emitters = Vec::new();
        for (root, aura, delays) in [
            (roots[0], false, &[0.05][..]),
            (roots[1], true, &[0.05][..]),
            (roots[2], true, &[0.05, 0.15, 0.25][..]),
        ] {
            assert_eq!(app.world.get::<Effect>(root).unwrap().manual_despawn, aura);
            let groups = app.world.get::<Children>(root).unwrap();
            assert_eq!(groups.len(), delays.len() * 2);
            for (groups, delay) in groups.chunks_exact(2).zip(delays) {
                let particle_transform = app.world.get::<Transform>(groups[0]).unwrap();
                assert_eq!(particle_transform.translation, Vec3::X * 0.5);
                assert_eq!(particle_transform.scale, Vec3::ONE);
                let mesh_transform = app.world.get::<Transform>(groups[1]).unwrap();
                assert_eq!(mesh_transform.translation, Vec3::X * 0.25);
                assert_eq!(mesh_transform.scale, Vec3::ONE);
                let mesh = app.world.get::<Children>(groups[1]).unwrap()[0];
                assert_eq!(app.world.get::<Transform>(mesh).unwrap().scale, Vec3::ONE);
                let emitter = app.world.get::<Children>(groups[0]).unwrap()[0];
                let sequence = app.world.get::<ParticleSequence>(emitter).unwrap();
                assert!((sequence.start_delay - delay).abs() < 1e-6);
                emitters.push(emitter);
            }
        }

        let motion = ZmoAsset {
            num_frames: 100,
            fps: 100,
            frame_events: Vec::new(),
            interpolation_interval: 0.1,
            bones: Vec::new(),
            animation_texture: None,
        };
        let mut time = Time::default();
        for (ms, emitting) in [
            (0, 0),
            (40, 0),
            (60, 3),
            (140, 3),
            (160, 4),
            (240, 4),
            (260, 5),
            (310, 5),
        ] {
            time.update_with_instant(time.startup() + Duration::from_millis(ms));
            *app.world.resource_mut::<Time>() = time.clone();
            for &emitter in &emitters {
                app.world
                    .get_mut::<TransformAnimation>(emitter)
                    .unwrap()
                    .advance(&motion, &time);
            }
            app.update();
            assert_eq!(
                emitters
                    .iter()
                    .filter(|&&entity| {
                        !app.world
                            .get::<ParticleRenderData>(entity)
                            .unwrap()
                            .sizes
                            .is_empty()
                    })
                    .count(),
                emitting
            );
        }
        let phase = |entity| {
            app.world
                .get::<TransformAnimation>(entity)
                .unwrap()
                .current_frame_index()
        };
        assert!(phase(emitters[0]) > phase(emitters[1])); // The normal effect did not delay its motion.
        for pair in emitters[2..].windows(2) {
            let frames_apart = phase(pair[0]) as i32 - phase(pair[1]) as i32;
            assert!((frames_apart - 10).abs() <= 1);
        }

        let render = |entity| app.world.get::<ParticleRenderData>(entity).unwrap();
        let normal = render(emitters[0]);
        for &emitter in &emitters[1..] {
            let aura = render(emitter);
            assert_eq!(aura.positions, normal.positions);
            assert_eq!(aura.sizes, normal.sizes);
        }
    }
}
