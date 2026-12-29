use super::*;
use crate::{
    components::CharacterModelPartIndex,
    model_loader::refinement_glow,
    zms_asset_loader::{ZmsAssetLoader, ZmsMaterialNumFaces},
};
use bevy::{asset::LoadState, render::view::VisibleEntities, time::TimeUpdateStrategy};
use rose_file_readers::{RoseFile, ZscFile};
use std::{
    fs,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

const FRAME: Extent3d = Extent3d {
    width: 512,
    height: 512,
    depth_or_array_layers: 1,
};

// Keep the camera and skin fixed. Only the refinement clock should move pixels.
#[test]
#[ignore = "requires a GPU and extracted RoseBrowser assets"]
fn refinement_models_gpu() -> anyhow::Result<()> {
    #[derive(serde::Deserialize)]
    struct Grades {
        item_grades: Vec<rose_data_json::FullItemGrade>,
    }

    let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let root = workspace.join("rosebrowser/client/data");
    let grades: Grades = serde_json::from_slice(&fs::read(
        workspace.join("rose-offline/rose-data-json/content/items.json"),
    )?)?;
    assert_eq!(grades.item_grades.len(), 10);
    let output = std::env::var_os("ROSE_REFINE_PREVIEW_DIR").map(PathBuf::from);
    if let Some(dir) = &output {
        fs::create_dir(dir)?;
    }
    let mut app = refinement_app();
    // Visibility is gathered in parallel. Give coplanar armour parts at the
    // same camera distance a stable draw order for exact frame comparisons.
    app.add_systems(Last, |mut views: Query<&mut VisibleEntities>| {
        for mut view in &mut views {
            view.entities.sort_unstable_by_key(|e| e.index());
        }
    });
    app.init_asset_loader::<ZmsAssetLoader>()
        .add_asset::<ZmsMaterialNumFaces>()
        .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(
            100,
        )));
    let server = app.world.resource::<AssetServer>().clone();
    let mut target = Image::new_fill(
        FRAME,
        TextureDimension::D2,
        &[0; 4],
        TextureFormat::Rgba8Unorm,
    );
    target.texture_descriptor.usage |= TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC;
    let image = app.world.resource_mut::<Assets<Image>>().add(target);
    let camera = app
        .world
        .spawn(Camera3dBundle {
            camera: Camera {
                target: RenderTarget::Image(image.clone()),
                ..default()
            },
            ..default()
        })
        .id();
    // At rest every joint times its inverse bind pose is the identity.
    // Keep the real ZMS joint indices and weights on all armour pieces.
    let skin = SkinnedMesh {
        joints: vec![app.world.spawn(SpatialBundle::default()).id(); 21],
        inverse_bindposes: app
            .world
            .resource_mut::<Assets<SkinnedMeshInverseBindposes>>()
            .add(vec![Mat4::IDENTITY; 21].into()),
    };

    for (list, models, armour) in [
        ("WEAPON/LIST_WEAPON.ZSC", &[920, 921, 922][..], false),
        ("AVATAR/LIST_MBODY.ZSC", &[345, 375][..], true),
        ("AVATAR/LIST_WBODY.ZSC", &[525][..], true),
    ] {
        let bytes = fs::read(root.join("3DDATA").join(list))?;
        let zsc = ZscFile::read((&bytes).into(), &())?;
        *app.world.get_mut::<Transform>(camera).unwrap() = if armour {
            Transform::from_xyz(0.35, 1.0, 2.15).looking_at(Vec3::Y * 0.85, Vec3::Y)
        } else {
            Transform::from_xyz(0.4, 0.5, 3.1).looking_at(Vec3::Y * 0.5, Vec3::new(-0.4, 0.9, 0.0))
        };
        for &id in models {
            let mut pieces = Vec::new();
            let mut pending = Vec::new();
            for part in &zsc.objects[id].parts {
                let src = &zsc.materials[part.material_id as usize];
                assert_eq!(src.is_skin, armour);
                let mesh: Handle<Mesh> =
                    server.load(root.join(zsc.meshes[part.mesh_id as usize].path()));
                let texture: Handle<Image> = server.load(root.join(src.path.path()));
                pending.extend([mesh.id(), texture.id()]);
                let material =
                    app.world
                        .resource_mut::<Assets<ObjectMaterial>>()
                        .add(ObjectMaterial {
                            base_texture: Some(texture),
                            alpha_value: (src.alpha != 1.0).then_some(src.alpha),
                            alpha_test: src.alpha_test,
                            alpha_enabled: src.alpha_enabled,
                            two_sided: src.two_sided,
                            z_test_enabled: src.z_test_enabled,
                            z_write_enabled: src.z_write_enabled,
                            skinned: src.is_skin,
                            ..default()
                        });
                let mut entity =
                    app.world
                        .spawn((SpatialBundle::default(), mesh, material.clone()));
                if armour {
                    entity.insert(skin.clone());
                }
                pieces.push((entity.id(), material));
            }
            assert!(!pieces.is_empty());
            let start = Instant::now();
            while server.get_group_load_state(pending.iter().copied()) != LoadState::Loaded {
                assert!(start.elapsed().as_secs() < 10, "missing assets for {id}");
                app.update();
            }
            for grade in 0..grades.item_grades.len() {
                let glow = refinement_glow(CharacterModelPartIndex { id, gem: 0, grade }, |g| {
                    grades
                        .item_grades
                        .get(usize::from(g))
                        .map(|row| row.glow_colour)
                });
                assert_eq!(glow.is_some(), grade > 0);
                for (part, material) in &pieces {
                    app.world
                        .resource_mut::<Assets<ObjectMaterial>>()
                        .get_mut(material)
                        .unwrap()
                        .glow = glow;
                    if glow.is_some() && !app.world.entity(*part).contains::<RefinedPart>() {
                        app.world.entity_mut(*part).insert(RefinedPart);
                    }
                }
                // Allow asset extraction and both the base and mask pipelines to finish.
                for _ in 0..3 {
                    app.update();
                }
                let first = read_pixels(&app, &image, Origin3d::ZERO, FRAME);
                for _ in 0..4 {
                    app.update();
                }
                let second = read_pixels(&app, &image, Origin3d::ZERO, FRAME);
                let moved = first
                    .chunks_exact(4)
                    .zip(second.chunks_exact(4))
                    .filter(|(a, b)| a[..3] != b[..3])
                    .count();
                if grade == 0 {
                    assert_eq!(moved, 0, "unrefined model {id} moved");
                    assert!(first.chunks_exact(4).filter(|p| p[..3] != [0; 3]).count() > 500);
                } else {
                    assert!(
                        moved > 100,
                        "model {id} +{grade} changed only {moved} pixels"
                    );
                }
                if let Some(dir) = &output {
                    if matches!(grade, 0 | 3 | 6 | 7 | 8 | 9) {
                        image::save_buffer(
                            dir.join(format!("{id}-{grade}.png")),
                            &first,
                            FRAME.width,
                            FRAME.height,
                            image::ColorType::Rgba8,
                        )?;
                    }
                }
            }
            println!(
                "{id}: {} parts, +0 static and +1..+9 animated",
                pieces.len()
            );
            for (part, _) in pieces {
                app.world.despawn(part);
            }
        }
    }
    Ok(())
}
