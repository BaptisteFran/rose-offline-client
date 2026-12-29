use super::{
    graphics_options, ObjectMaterial, ObjectMaterialGlow, ObjectMaterialPlugin, RefinedPart,
    ZoneLightingPlugin,
};
use crate::{resources::AppState, Config};
use bevy::{
    core_pipeline::clear_color::ClearColor,
    prelude::*,
    render::{
        camera::RenderTarget,
        mesh::{
            skinning::{SkinnedMesh, SkinnedMeshInverseBindposes},
            VertexAttributeValues,
        },
        pipelined_rendering::PipelinedRenderingPlugin,
        render_asset::RenderAssets,
        render_resource::*,
        renderer::{RenderDevice, RenderQueue},
        RenderApp,
    },
};

const SIZE: Extent3d = Extent3d {
    width: 256,
    height: 256,
    depth_or_array_layers: 1,
};

fn center_pixel(app: &App, image: &Handle<Image>) -> [u8; 3] {
    let render = &app.sub_app(RenderApp).world;
    let device = render.resource::<RenderDevice>();
    let queue = render.resource::<RenderQueue>();
    let source = &render
        .resource::<RenderAssets<Image>>()
        .get(image)
        .unwrap()
        .texture;
    let buffer = device.create_buffer(&BufferDescriptor {
        label: None,
        size: 4,
        usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&CommandEncoderDescriptor::default());
    encoder.copy_texture_to_buffer(
        ImageCopyTexture {
            origin: Origin3d {
                x: SIZE.width / 2,
                y: SIZE.height / 2,
                z: 0,
            },
            ..source.as_image_copy()
        },
        ImageCopyBuffer {
            buffer: &buffer,
            layout: ImageDataLayout::default(),
        },
        Extent3d::default(),
    );
    queue.submit([encoder.finish()]);
    let slice = buffer.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(MapMode::Read, move |r| tx.send(r).unwrap());
    for _ in 0..100 {
        queue.submit([]);
        if let Ok(result) = rx.recv_timeout(std::time::Duration::from_millis(5)) {
            result.unwrap();
            return slice.get_mapped_range()[..3].try_into().unwrap();
        }
    }
    panic!("GPU readback timed out");
}

// Wait for asynchronously compiled model and post-processing pipelines.
fn expect_pixel(app: &mut App, image: &Handle<Image>, expected: [u8; 3]) {
    let start = std::time::Instant::now();
    loop {
        app.update();
        let actual = center_pixel(app, image);
        if actual
            .iter()
            .zip(expected)
            .all(|(&x, y)| x.abs_diff(y) <= 1)
        {
            break;
        }
        assert!(
            start.elapsed().as_secs() < 5,
            "expected {expected:?}, read {actual:?}"
        );
    }
}

#[test]
#[ignore = "requires a GPU"]
fn refinement_gpu() {
    let mut app = App::new();
    app.insert_resource(Msaa::Off)
        .insert_resource(ClearColor(Color::BLACK))
        .insert_resource(Config::default())
        .insert_resource(State::new(AppState::Game))
        .add_plugins(
            DefaultPlugins
                .build()
                .disable::<bevy::winit::WinitPlugin>()
                .disable::<PipelinedRenderingPlugin>()
                .set(WindowPlugin {
                    primary_window: None,
                    exit_condition: bevy::window::ExitCondition::DontExit,
                    ..default()
                })
                .set(bevy::pbr::PbrPlugin {
                    prepass_enabled: false,
                }),
        )
        .add_plugins((ZoneLightingPlugin, ObjectMaterialPlugin::default()))
        .add_systems(
            PostStartup,
            |mut commands: Commands, lights: Query<Entity, With<DirectionalLight>>| {
                for light in &lights {
                    commands.entity(light).despawn();
                }
            },
        );
    graphics_options::install(&mut app);
    let start = std::time::Instant::now();
    while !app.ready() {
        bevy::tasks::tick_global_task_pools_on_main_thread();
        assert!(start.elapsed().as_secs() < 5, "Renderer unavailable");
    }
    app.finish();
    app.cleanup();

    let mut target = Image::new_fill(
        SIZE,
        TextureDimension::D2,
        &[0; 4],
        TextureFormat::Rgba8Unorm,
    );
    target.texture_descriptor.usage |= TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC;
    let mut images = app.world.resource_mut::<Assets<Image>>();
    let image = images.add(target);
    let tex = images.add(Image::new_fill(
        Extent3d::default(),
        TextureDimension::D2,
        &[100, 100, 100, 255],
        TextureFormat::Rgba8Unorm,
    ));
    app.world.spawn(Camera3dBundle {
        camera: Camera {
            target: RenderTarget::Image(image.clone()),
            ..default()
        },
        transform: Transform::from_xyz(0.0, 0.0, 3.0).looking_at(Vec3::ZERO, Vec3::Y),
        ..default()
    });
    let mesh = app
        .world
        .resource_mut::<Assets<Mesh>>()
        .add(shape::Quad::default().into());
    let mat = app
        .world
        .resource_mut::<Assets<ObjectMaterial>>()
        .add(ObjectMaterial {
            base_texture: Some(tex),
            glow: Some(ObjectMaterialGlow::Texture(Vec3::new(1.0, 0.5, 0.0))),
            ..default()
        });
    let part = app
        .world
        .spawn((
            SpatialBundle::default(),
            mesh.clone(),
            mat.clone(),
            RefinedPart,
        ))
        .id();

    // At the +9 peak, 100 + 100 * (1, 0.5, 0) * 8 * 15 / 255 * 1.30 * 1.98
    // stays below saturation on every channel.
    let lit = [221, 161, 100];
    let plain = [100; 3];
    expect_pixel(&mut app, &image, lit);
    app.world.entity_mut(part).remove::<RefinedPart>();
    expect_pixel(&mut app, &image, plain);
    app.world.entity_mut(part).insert(RefinedPart);
    expect_pixel(&mut app, &image, lit);

    // Place the right edge at the viewport midpoint. The first pixel outside
    // receives 6.1823 of the 16 samples after filtering at 1.39 spread. Its
    // 8-bit blurred mask [47, 23, 0] gets the full 1.94 exterior gain.
    app.world.get_mut::<Transform>(part).unwrap().translation.x = -0.5;
    expect_pixel(&mut app, &image, [91, 45, 0]);
    app.world.get_mut::<Transform>(part).unwrap().translation.x = 0.0;
    expect_pixel(&mut app, &image, lit);

    // A non-refined piece in front must occlude the refinement mask.
    let blocker = app
        .world
        .spawn((
            SpatialBundle::from_transform(Transform::from_xyz(0.0, 0.0, 0.5)),
            mesh,
            mat.clone(),
        ))
        .id();
    expect_pixel(&mut app, &image, plain);
    app.world.despawn(blocker);
    expect_pixel(&mut app, &image, lit);

    // An armour mesh follows the same mask path with skinned vertices.
    app.world.despawn(part);
    let joint = app.world.spawn(SpatialBundle::default()).id();
    let mut quad = Mesh::from(shape::Quad::default());
    quad.insert_attribute(
        Mesh::ATTRIBUTE_JOINT_INDEX,
        VertexAttributeValues::Uint16x4(vec![[0; 4]; 4]),
    );
    quad.insert_attribute(Mesh::ATTRIBUTE_JOINT_WEIGHT, vec![[1.0, 0.0, 0.0, 0.0]; 4]);
    let mesh = app.world.resource_mut::<Assets<Mesh>>().add(quad);
    let inverse_bindposes = app
        .world
        .resource_mut::<Assets<SkinnedMeshInverseBindposes>>()
        .add(vec![Mat4::IDENTITY].into());
    let armour = app
        .world
        .spawn((
            SpatialBundle::default(),
            mesh,
            mat.clone(),
            RefinedPart,
            SkinnedMesh {
                inverse_bindposes,
                joints: vec![joint],
            },
        ))
        .id();
    expect_pixel(&mut app, &image, lit);

    // Disguise fades the equipment itself, with no residual glow.
    app.world
        .resource_mut::<Assets<ObjectMaterial>>()
        .get_mut(&mat)
        .unwrap()
        .opacity = 0.3;
    expect_pixel(&mut app, &image, [30; 3]);
    app.world.entity_mut(armour).insert(Visibility::Hidden);
    expect_pixel(&mut app, &image, [0; 3]);
}
