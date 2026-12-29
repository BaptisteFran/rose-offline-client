use arrayvec::ArrayVec;
use bevy::{
    core_pipeline::{
        bloom::BloomSettings,
        core_3d::{graph::node, Camera3d, Opaque3d, CORE_3D},
        fullscreen_vertex_shader::fullscreen_shader_vertex_state,
        upscaling::{UpscalingNode, ViewUpscalingPipeline},
    },
    ecs::query::QueryItem,
    math::{Mat4, UVec2, Vec4Swizzles},
    prelude::{
        apply_deferred, App, Camera, Commands, Component, Entity, FromWorld, HandleUntyped,
        IntoSystemConfigs, Msaa, Plugin, PostUpdate, Projection, Query, Res, ResMut, Resource,
        Shader, State, With, World,
    },
    reflect::TypeUuid,
    render::{
        camera::{
            CameraOutputMode, CameraRenderGraph, CameraUpdateSystem, ExtractedCamera,
            NormalizedRenderTarget,
        },
        render_graph::{
            NodeRunError, RenderGraph, RenderGraphApp, RenderGraphContext, ViewNode, ViewNodeRunner,
        },
        render_phase::RenderPhase,
        render_resource::*,
        renderer::{RenderContext, RenderDevice},
        texture::TextureCache,
        view::{ExtractedView, ViewDepthTexture, ViewTarget, VisibleEntities},
        Extract, ExtractSchedule, Render, RenderApp, RenderSet,
    },
    window::{PrimaryWindow, Window},
};
use serde::{Deserialize, Serialize};

use super::{
    object_material::RefinementMeshes, shader_assets::register_shader, world_ui::ExtractedWorldUi,
};
use crate::{animation::RoseAnimationSystem, resources::AppState, Config};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct GraphicsOptions {
    pub bloom_enabled: bool,
    pub bloom_level: BloomLevel,
    pub cell_shade_enabled: bool,
    pub cell_shade_level: CellShadeLevel,
    pub antialias_enabled: bool,
    pub render_scale_level: RenderScaleLevel,
    pub view_distance_level: ViewDistanceLevel,
}

impl Default for GraphicsOptions {
    fn default() -> Self {
        Self {
            bloom_enabled: true,
            bloom_level: BloomLevel::Normal,
            cell_shade_enabled: false,
            cell_shade_level: CellShadeLevel::Toon,
            antialias_enabled: true,
            render_scale_level: RenderScaleLevel::Auto,
            view_distance_level: ViewDistanceLevel::Medium,
        }
    }
}

impl GraphicsOptions {
    fn use_fxaa(self, window_scale: f64) -> bool {
        self.antialias_enabled
            && self.render_scale_level.pixel_ratio(window_scale) <= FXAA_MAX_PIXEL_RATIO
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BloomLevel {
    Subtle,
    #[default]
    #[serde(rename = "default", alias = "normal")]
    Normal,
    Strong,
    Intense,
}

impl BloomLevel {
    // Strength, radius, threshold (settings.js and SceneBloom's Normal baseline).
    fn parameters(self) -> [f32; 3] {
        match self {
            Self::Subtle => [0.35, 1.0, 0.92],
            Self::Normal => [0.93, 1.48, 0.85],
            Self::Strong => [0.75, 1.2, 0.82],
            Self::Intense => [1.0, 1.4, 0.78],
        }
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CellShadeLevel {
    Soft,
    #[default]
    Toon,
    Anime,
}

impl CellShadeLevel {
    // Luma bands, quantization strength, texture detail, outline strength.
    fn parameters(self, depth_offset: f32) -> [f32; 5] {
        let [steps, quantize, detail, outline] = match self {
            Self::Soft => [10.0, 0.30, 0.95, 0.45],
            Self::Toon => [8.0, 0.50, 0.90, 0.52],
            Self::Anime => [6.0, 0.60, 0.85, 0.60],
        };
        [steps, quantize, detail, outline, depth_offset]
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RenderScaleLevel {
    Low,
    Native,
    #[default]
    Auto,
    High,
    Max,
}

impl RenderScaleLevel {
    fn pixel_ratio(self, window_scale: f64) -> f64 {
        match self {
            Self::Low => 0.75,
            Self::Native => 1.0,
            Self::Auto => window_scale.min(2.0),
            Self::High => 1.5,
            Self::Max => 2.0,
        }
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ViewDistanceLevel {
    Low,
    #[default]
    Medium,
    High,
    Ultra,
}

impl ViewDistanceLevel {
    fn camera_far(self) -> f32 {
        let radius = match self {
            Self::Low => 180.0,
            Self::Medium => 300.0,
            Self::High => 450.0,
            Self::Ultra => 650.0,
        };
        radius + 250.0
    }
}

const BLOOM_SHADER: HandleUntyped =
    HandleUntyped::weak_from_u64(Shader::TYPE_UUID, 0xbded28b278165d64);
const POST_SHADER: HandleUntyped =
    HandleUntyped::weak_from_u64(Shader::TYPE_UUID, 0x7d1268ed64a69983);
const WORLD_EFFECTS: &str = "rose_world_graphics_effects";
const BLOOM_MIPS: usize = 5;
// Finer than SCRIPTS/INIT.LUA setGlowmapSize(256), which still sets the radius.
const REFINE_HALO_SIZE: UVec2 = UVec2::new(1024, 512);
const FXAA_MAX_PIXEL_RATIO: f64 = 1.5;

pub(crate) fn install(app: &mut App) {
    app.add_plugins(GraphicsOptionsPlugin);
}

struct GraphicsOptionsPlugin;

impl Plugin for GraphicsOptionsPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(
            PostUpdate,
            apply_view_distance
                .after(RoseAnimationSystem)
                .before(CameraUpdateSystem),
        );
        if app.get_sub_app(RenderApp).is_err() {
            return;
        }
        register_shader!(app, BLOOM_SHADER);
        register_shader!(app, POST_SHADER);

        let render_app = app.sub_app_mut(RenderApp);
        render_app
            .init_resource::<SpecializedRenderPipelines<GraphicsPipeline>>()
            .add_systems(ExtractSchedule, extract_world_options)
            .add_systems(
                Render,
                (configure_world_view, apply_deferred)
                    .chain()
                    .after(RenderSet::ExtractCommands)
                    .before(RenderSet::Prepare),
            )
            .add_systems(Render, queue_world_effects.in_set(RenderSet::Queue))
            .add_render_graph_node::<ViewNodeRunner<WorldEffectsNode>>(CORE_3D, WORLD_EFFECTS)
            .add_render_graph_edges(CORE_3D, &[node::TONEMAPPING, WORLD_EFFECTS, node::FXAA]);

        // The fork's final blit uses nearest sampling. Keep it as a fallback and
        // preserve the existing graph edges, but filter scaled world views.
        type ResolveRunner = ViewNodeRunner<WorldResolveNode>;
        let resolve = ResolveRunner::from_world(&mut render_app.world);
        let mut graph = render_app.world.resource_mut::<RenderGraph>();
        let upscaling = graph
            .get_sub_graph_mut(CORE_3D)
            .unwrap()
            .get_node_state_mut(node::UPSCALING)
            .unwrap();
        upscaling.node = Box::new(resolve);
        upscaling.type_name = std::any::type_name::<ResolveRunner>();
    }

    fn finish(&self, app: &mut App) {
        if let Ok(render_app) = app.get_sub_app_mut(RenderApp) {
            render_app.init_resource::<GraphicsPipeline>();
        }
    }
}

fn targets_window(camera: &Camera, primary_window: Entity) -> bool {
    camera.is_active
        && matches!(camera.target.normalize(Some(primary_window)),
        Some(NormalizedRenderTarget::Window(window)) if window.entity() == primary_window)
}

fn is_world_view(camera: &Camera, graph: &CameraRenderGraph, primary_window: Entity) -> bool {
    camera.viewport.is_none() && graph.as_ref() == CORE_3D && targets_window(camera, primary_window)
}

fn uses_view_distance(state: AppState) -> bool {
    !matches!(state, AppState::GameLogin | AppState::GameCharacterSelect)
}

fn apply_view_distance(
    config: Res<Config>,
    state: Res<State<AppState>>,
    window: Query<Entity, With<PrimaryWindow>>,
    mut cameras: Query<(&Camera, &CameraRenderGraph, &mut Projection), With<Camera3d>>,
) {
    if !uses_view_distance(*state.get()) {
        return;
    }
    let Ok(window) = window.get_single() else {
        return;
    };
    for (camera, graph, mut projection) in &mut cameras {
        if !is_world_view(camera, graph, window) {
            continue;
        }
        if let Projection::Perspective(perspective) = projection.as_ref() {
            let far = config
                .graphics
                .options
                .view_distance_level
                .camera_far()
                .max(perspective.near + 1.0);
            if perspective.far != far {
                let Projection::Perspective(perspective) = &mut *projection else {
                    unreachable!()
                };
                perspective.far = far;
            }
        }
    }
}

#[derive(Component)]
struct WorldGraphicsView {
    options: GraphicsOptions,
    window_physical_size: UVec2,
    window_scale: f64,
    clip_far: Option<f32>,
    scaled: bool,
    bloom_gain: f32,
}

impl WorldGraphicsView {
    fn for_window(
        window: &Window,
        options: GraphicsOptions,
        state: AppState,
        far: f32,
    ) -> Option<Self> {
        // The fork's camera caches size until a resize event or projection
        // change. Winit can update physical size and DPI without a resize event.
        let window_physical_size = UVec2::new(window.physical_width(), window.physical_height());
        (window_physical_size.min_element() > 0).then(|| Self {
            options,
            window_physical_size,
            window_scale: window.scale_factor(),
            clip_far: uses_view_distance(state).then_some(far),
            scaled: false,
            bloom_gain: 1.0,
        })
    }

    fn raster_size(&self, device_limit: u32) -> UVec2 {
        scene_size(
            self.window_physical_size,
            self.window_scale,
            self.options
                .render_scale_level
                .pixel_ratio(self.window_scale),
            device_limit,
        )
    }
}

fn extract_world_options(
    mut commands: Commands,
    config: Extract<Res<Config>>,
    state: Extract<Res<State<AppState>>>,
    window: Extract<Query<(Entity, &Window), With<PrimaryWindow>>>,
    all_cameras: Extract<Query<&Camera>>,
    world_cameras: Extract<
        Query<(Entity, &Camera, &CameraRenderGraph, &Projection), With<Camera3d>>,
    >,
) {
    let Ok((window, window_info)) = window.get_single() else {
        return;
    };
    // Bevy shares the intermediate buffers between cameras for a target. The
    // primary window currently has one 3D view; preview cameras target images.
    if all_cameras
        .iter()
        .filter(|camera| targets_window(camera, window))
        .take(2)
        .count()
        != 1
    {
        return;
    }
    for (entity, camera, graph, projection) in &world_cameras {
        let Projection::Perspective(projection) = projection else {
            continue;
        };
        if is_world_view(camera, graph, window) {
            if let Some(view) = WorldGraphicsView::for_window(
                window_info,
                config.graphics.options,
                *state.get(),
                projection.far,
            ) {
                commands.get_or_spawn(entity).insert(view);
            }
        }
    }
}

fn scene_size(physical: UVec2, window_scale: f64, pixel_ratio: f64, device_limit: u32) -> UVec2 {
    let limit_ratio = f64::from(device_limit) / f64::from(physical.max_element());
    let relative_scale = (pixel_ratio / window_scale).min(limit_ratio);
    (physical.as_dvec2() * relative_scale)
        .round()
        .as_uvec2()
        .max(UVec2::ONE)
}

fn apply_far_clip(projection: &mut Mat4, far: Option<f32>) {
    let Some(far) = far else { return };
    // Bevy's perspective matrix is infinite reverse Z. The main-world far
    // plane culls bounds; this finite render projection additionally clips
    // crossing geometry (and meshes without bounds).
    let near = projection.w_axis.z;
    if near.is_finite() && near > 0.0 && far > near {
        projection.z_axis.z = near / (far - near);
        projection.w_axis.z = near * (1.0 + projection.z_axis.z);
    }
}

fn configure_world_view(
    mut commands: Commands,
    device: Res<RenderDevice>,
    msaa: Res<Msaa>,
    mut world_ui: Option<ResMut<ExtractedWorldUi>>,
    mut views: Query<(
        Entity,
        &mut WorldGraphicsView,
        &mut ExtractedCamera,
        &mut ExtractedView,
        &mut Camera3d,
        Option<&BloomSettings>,
    )>,
) {
    for (entity, mut settings, mut camera, mut view, mut camera_3d, legacy_bloom) in &mut views {
        let physical = settings.window_physical_size;
        let raster = settings.raster_size(device.limits().max_texture_dimension_2d);
        settings.scaled = raster != physical;
        if settings.scaled {
            if let Some(world_ui) = world_ui.as_deref_mut() {
                // Nameplates and world health bars draw into the 3D target, but
                // specify offsets and sizes in output pixels. Preview views
                // already opt out of this shared world-UI queue.
                let scale = raster.as_vec2() / physical.as_vec2();
                for rect in &mut world_ui.rects {
                    rect.screen_offset *= scale;
                    rect.screen_size *= scale;
                }
            }
        }
        // Only the render-world intermediates shrink/grow. The camera target,
        // swapchain, window, cursor coordinates and UI remain native-sized.
        camera.physical_target_size = Some(raster);
        camera.physical_viewport_size = Some(raster);
        view.viewport.z = raster.x;
        view.viewport.w = raster.y;
        apply_far_clip(&mut view.projection, settings.clip_far);

        if settings.options.cell_shade_enabled && *msaa == Msaa::Off {
            camera_3d.depth_texture_usages = (TextureUsages::from(camera_3d.depth_texture_usages)
                | TextureUsages::TEXTURE_BINDING)
                .into();
        }
        if let Some(legacy_bloom) = legacy_bloom {
            // Legacy bloom only extracts in HDR. Keep its debug intensity as a
            // gain on our single bloom pass instead of running both effects.
            settings.bloom_gain = legacy_bloom.intensity / BloomSettings::NATURAL.intensity;
            commands.entity(entity).remove::<BloomSettings>();
        }
    }
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Pass {
    PrefilterRefinement,
    BlurRefinement,
    CompositeRefinement,
    ExtractBloom,
    BlurHorizontal,
    BlurVertical,
    CompositeBloom,
    CelShade,
    Fxaa,
    Resolve,
}

impl Pass {
    fn entry_point(self) -> &'static str {
        match self {
            Self::PrefilterRefinement => "refine_prefilter",
            Self::BlurRefinement => "refine_blur",
            Self::CompositeRefinement => "refine_composite",
            Self::ExtractBloom => "bloom_extract",
            Self::BlurHorizontal => "bloom_horizontal",
            Self::BlurVertical => "bloom_vertical",
            Self::CompositeBloom => "bloom_composite",
            Self::CelShade => "cel_shade",
            Self::Fxaa => "fxaa",
            Self::Resolve => "resolve_scale",
        }
    }

    fn shader(self) -> HandleUntyped {
        match self {
            Self::PrefilterRefinement
            | Self::BlurRefinement
            | Self::CompositeRefinement
            | Self::ExtractBloom
            | Self::BlurHorizontal
            | Self::BlurVertical
            | Self::CompositeBloom => BLOOM_SHADER,
            _ => POST_SHADER,
        }
    }

    fn constant_bytes(self) -> u32 {
        match self {
            Self::ExtractBloom
            | Self::BlurHorizontal
            | Self::BlurVertical
            | Self::CompositeBloom => 12,
            Self::CelShade => 20,
            Self::PrefilterRefinement
            | Self::BlurRefinement
            | Self::CompositeRefinement
            | Self::Fxaa
            | Self::Resolve => 0,
        }
    }
}

#[derive(Resource)]
struct GraphicsPipeline {
    color: BindGroupLayout,
    color_and_depth: BindGroupLayout,
    refinement: BindGroupLayout,
    bloom_mips: BindGroupLayout,
    sampler: Sampler,
}

impl FromWorld for GraphicsPipeline {
    fn from_world(world: &mut World) -> Self {
        let device = world.resource::<RenderDevice>();
        let layout = |label, samples: &[TextureSampleType]| {
            let entries: ArrayVec<_, { BLOOM_MIPS + 1 }> =
                std::iter::once(BindGroupLayoutEntry {
                    binding: 0,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Sampler(SamplerBindingType::Filtering),
                    count: None,
                })
                .chain(samples.iter().enumerate().map(|(index, &sample_type)| {
                    BindGroupLayoutEntry {
                        binding: index as u32 + 1,
                        visibility: ShaderStages::FRAGMENT,
                        ty: BindingType::Texture {
                            sample_type,
                            view_dimension: TextureViewDimension::D2,
                            multisampled: false,
                        },
                        count: None,
                    }
                }))
                .collect();
            device.create_bind_group_layout(&BindGroupLayoutDescriptor {
                label: Some(label),
                entries: &entries,
            })
        };
        let color = TextureSampleType::Float { filterable: true };
        Self {
            color: layout("graphics color", &[color]),
            color_and_depth: layout(
                "graphics color and depth",
                &[color, TextureSampleType::Depth],
            ),
            refinement: layout("refinement glow, mask and aura", &[color; 3]),
            bloom_mips: layout("graphics bloom mips", &[color; BLOOM_MIPS]),
            sampler: device.create_sampler(&SamplerDescriptor {
                label: Some("graphics linear sampler"),
                mag_filter: FilterMode::Linear,
                min_filter: FilterMode::Linear,
                ..Default::default()
            }),
        }
    }
}

impl SpecializedRenderPipeline for GraphicsPipeline {
    type Key = (Pass, TextureFormat, Option<BlendState>);

    fn specialize(&self, (pass, format, blend): Self::Key) -> RenderPipelineDescriptor {
        RenderPipelineDescriptor {
            label: Some(pass.entry_point().into()),
            layout: vec![self.layout(pass).clone()],
            vertex: fullscreen_shader_vertex_state(),
            fragment: Some(FragmentState {
                shader: pass.shader().typed(),
                shader_defs: vec![],
                entry_point: pass.entry_point().into(),
                targets: vec![Some(ColorTargetState {
                    format,
                    blend,
                    write_mask: ColorWrites::ALL,
                })],
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            push_constant_ranges: if pass.constant_bytes() == 0 {
                vec![]
            } else {
                vec![PushConstantRange {
                    stages: ShaderStages::FRAGMENT,
                    range: 0..pass.constant_bytes(),
                }]
            },
        }
    }
}

impl GraphicsPipeline {
    fn layout(&self, pass: Pass) -> &BindGroupLayout {
        match pass {
            Pass::CompositeRefinement => &self.refinement,
            Pass::CompositeBloom => &self.bloom_mips,
            Pass::CelShade => &self.color_and_depth,
            _ => &self.color,
        }
    }

    fn draw(
        &self,
        context: &mut RenderContext,
        pipeline: &RenderPipeline,
        pass: Pass,
        output: RenderPassColorAttachment,
        inputs: &[&TextureView],
        constants: &[f32],
    ) {
        let entries: ArrayVec<_, { BLOOM_MIPS + 1 }> = std::iter::once(BindGroupEntry {
            binding: 0,
            resource: BindingResource::Sampler(&self.sampler),
        })
        .chain(
            inputs
                .iter()
                .enumerate()
                .map(|(i, texture)| BindGroupEntry {
                    binding: i as u32 + 1,
                    resource: BindingResource::TextureView(texture),
                }),
        )
        .collect();
        let bind_group = context
            .render_device()
            .create_bind_group(&BindGroupDescriptor {
                label: Some(pass.entry_point()),
                layout: self.layout(pass),
                entries: &entries,
            });
        let mut render_pass = context
            .command_encoder()
            .begin_render_pass(&RenderPassDescriptor {
                label: Some(pass.entry_point()),
                color_attachments: &[Some(output)],
                depth_stencil_attachment: None,
            });
        render_pass.set_pipeline(pipeline);
        render_pass.set_bind_group(0, &bind_group, &[]);
        if !constants.is_empty() {
            render_pass.set_push_constants(
                ShaderStages::FRAGMENT,
                0,
                bytemuck::cast_slice(constants),
            );
        }
        render_pass.draw(0..3, 0..1);
    }
}

#[derive(Component, Default)]
struct QueuedEffects {
    refinement: Option<QueuedRefinement>,
    bloom: Option<QueuedBloom>,
    cel: Option<(CachedRenderPipelineId, [f32; 5])>,
    fxaa: Option<CachedRenderPipelineId>,
    resolve: Option<CachedRenderPipelineId>,
}

struct QueuedRefinement {
    phase: RenderPhase<Opaque3d>,
    mask: TextureView,
    filtered: TextureView,
    blurred: TextureView,
    aura_scratch: TextureView,
    aura: TextureView,
    prefilter: CachedRenderPipelineId,
    blur: CachedRenderPipelineId,
    horizontal: CachedRenderPipelineId,
    vertical: CachedRenderPipelineId,
    composite: CachedRenderPipelineId,
}

struct QueuedBloom {
    pipelines: [CachedRenderPipelineId; 4],
    parameters: [f32; 3],
    extract: TextureView,
    mips: [(TextureView, TextureView); BLOOM_MIPS],
}

fn bloom_sizes(scene: UVec2) -> [UVec2; BLOOM_MIPS + 1] {
    let mut size = (scene + UVec2::ONE) / 2;
    std::array::from_fn(|_| {
        let current = size;
        size = (size / 2).max(UVec2::ONE);
        current
    })
}

const ADDITIVE_BLOOM: BlendState = BlendState {
    color: BlendComponent {
        src_factor: BlendFactor::One,
        dst_factor: BlendFactor::One,
        operation: BlendOperation::Add,
    },
    alpha: BlendComponent {
        src_factor: BlendFactor::Zero,
        dst_factor: BlendFactor::One,
        operation: BlendOperation::Add,
    },
};

fn queue_world_effects(
    mut commands: Commands,
    mut refinements: RefinementMeshes,
    mut specialized: ResMut<SpecializedRenderPipelines<GraphicsPipeline>>,
    mut textures: ResMut<TextureCache>,
    pipeline: Res<GraphicsPipeline>,
    cache: Res<PipelineCache>,
    device: Res<RenderDevice>,
    views: Query<(
        Entity,
        Option<&WorldGraphicsView>,
        &VisibleEntities,
        &ExtractedCamera,
        &ExtractedView,
        &ViewTarget,
        &ViewDepthTexture,
    )>,
) {
    for (entity, view, visible, camera, extracted, target, depth) in &views {
        let format = target.main_texture_format();
        let mut specialize =
            |pass, format, blend| specialized.specialize(&cache, &pipeline, (pass, format, blend));
        let mut effects = QueuedEffects::default();
        let mut make_texture = |size: UVec2, format, label| {
            textures
                .get(
                    &device,
                    TextureDescriptor {
                        label: Some(label),
                        size: Extent3d {
                            width: size.x,
                            height: size.y,
                            depth_or_array_layers: 1,
                        },
                        mip_level_count: 1,
                        sample_count: 1,
                        dimension: TextureDimension::D2,
                        format,
                        usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING,
                        view_formats: &[],
                    },
                )
                .default_view
        };
        if depth.texture.sample_count() == 1 && camera.viewport.is_none() {
            let phase = refinements.queue(&cache, extracted, visible);
            if !phase.items.is_empty() {
                let raw_rgb = TextureFormat::Rgba8Unorm;
                let aura_size = REFINE_HALO_SIZE / 2;
                effects.refinement = Some(QueuedRefinement {
                    phase,
                    mask: make_texture(extracted.viewport.zw(), raw_rgb, "refinement mask"),
                    filtered: make_texture(REFINE_HALO_SIZE, raw_rgb, "refinement filtered mask"),
                    blurred: make_texture(REFINE_HALO_SIZE, raw_rgb, "refinement glow"),
                    aura_scratch: make_texture(aura_size, raw_rgb, "refinement aura scratch"),
                    aura: make_texture(aura_size, raw_rgb, "refinement aura"),
                    prefilter: specialize(Pass::PrefilterRefinement, raw_rgb, None),
                    blur: specialize(Pass::BlurRefinement, raw_rgb, None),
                    horizontal: specialize(Pass::BlurHorizontal, raw_rgb, None),
                    vertical: specialize(Pass::BlurVertical, raw_rgb, None),
                    composite: specialize(Pass::CompositeRefinement, format, Some(ADDITIVE_BLOOM)),
                });
            }
        }
        // The dressing room uses an image camera. It shares equipment glow,
        // while scene bloom, scaling and antialiasing belong to the world.
        let Some(view) = view else {
            if effects.refinement.is_some() {
                commands.entity(entity).insert(effects);
            }
            continue;
        };
        let options = view.options;
        if options.bloom_enabled && view.bloom_gain > 0.0 {
            let mut parameters = options.bloom_level.parameters();
            parameters[0] *= view.bloom_gain;
            let mut make_texture = |size| make_texture(size, format, "graphics bloom target");
            let sizes = bloom_sizes(extracted.viewport.zw());
            effects.bloom = Some(QueuedBloom {
                pipelines: [
                    Pass::ExtractBloom,
                    Pass::BlurHorizontal,
                    Pass::BlurVertical,
                    Pass::CompositeBloom,
                ]
                .map(|pass| {
                    specialize(
                        pass,
                        format,
                        (pass == Pass::CompositeBloom).then_some(ADDITIVE_BLOOM),
                    )
                }),
                parameters,
                extract: make_texture(sizes[0]),
                mips: std::array::from_fn(|i| {
                    (make_texture(sizes[i + 1]), make_texture(sizes[i + 1]))
                }),
            });
        }
        if options.cell_shade_enabled && depth.texture.sample_count() == 1 {
            effects.cel = Some((
                specialize(Pass::CelShade, format, None),
                options
                    .cell_shade_level
                    .parameters(extracted.projection.z_axis.z),
            ));
        }
        if options.use_fxaa(view.window_scale) {
            effects.fxaa = Some(specialize(Pass::Fxaa, format, None));
        }
        if view.scaled {
            if let CameraOutputMode::Write { blend_state, .. } = camera.output_mode {
                effects.resolve = Some(specialize(
                    Pass::Resolve,
                    target.out_texture_format(),
                    blend_state,
                ));
            }
        }
        commands.entity(entity).insert(effects);
    }
}

fn overwrite(view: &TextureView) -> RenderPassColorAttachment<'_> {
    RenderPassColorAttachment {
        view,
        resolve_target: None,
        ops: Operations::default(),
    }
}

#[derive(Default)]
struct WorldEffectsNode;

impl ViewNode for WorldEffectsNode {
    type ViewQuery = (
        &'static ViewTarget,
        &'static ViewDepthTexture,
        &'static QueuedEffects,
    );

    fn run(
        &self,
        graph: &mut RenderGraphContext,
        context: &mut RenderContext,
        (target, depth, effects): QueryItem<Self::ViewQuery>,
        world: &World,
    ) -> Result<(), NodeRunError> {
        let cache = world.resource::<PipelineCache>();
        let graphics = world.resource::<GraphicsPipeline>();
        if let Some(bloom) = &effects.bloom {
            if let [Some(extract), Some(horizontal), Some(vertical), Some(composite)] =
                bloom.pipelines.map(|id| cache.get_render_pipeline(id))
            {
                graphics.draw(
                    context,
                    extract,
                    Pass::ExtractBloom,
                    overwrite(&bloom.extract),
                    &[target.main_texture_view()],
                    &bloom.parameters,
                );
                let mut source = &bloom.extract;
                for (scratch, mip) in &bloom.mips {
                    graphics.draw(
                        context,
                        horizontal,
                        Pass::BlurHorizontal,
                        overwrite(scratch),
                        &[source],
                        &bloom.parameters,
                    );
                    graphics.draw(
                        context,
                        vertical,
                        Pass::BlurVertical,
                        overwrite(mip),
                        &[scratch],
                        &bloom.parameters,
                    );
                    source = mip;
                }
                let mips = std::array::from_fn::<_, BLOOM_MIPS, _>(|i| &bloom.mips[i].1);
                // Only sample the mips here; blending in place avoids copying the scene.
                let output = target.get_unsampled_color_attachment(Operations {
                    load: LoadOp::Load,
                    store: true,
                });
                graphics.draw(
                    context,
                    composite,
                    Pass::CompositeBloom,
                    output,
                    &mips,
                    &bloom.parameters,
                );
            }
        }
        if let Some((id, params)) = &effects.cel {
            if let Some(pipeline) = cache.get_render_pipeline(*id) {
                let write = target.post_process_write();
                graphics.draw(
                    context,
                    pipeline,
                    Pass::CelShade,
                    overwrite(write.destination),
                    &[write.source, &depth.view],
                    params,
                );
            }
        }
        if let Some(refinement) = &effects.refinement {
            if let (
                Some(prefilter),
                Some(blur),
                Some(horizontal),
                Some(vertical),
                Some(composite),
            ) = (
                cache.get_render_pipeline(refinement.prefilter),
                cache.get_render_pipeline(refinement.blur),
                cache.get_render_pipeline(refinement.horizontal),
                cache.get_render_pipeline(refinement.vertical),
                cache.get_render_pipeline(refinement.composite),
            ) {
                {
                    let mut pass = context.begin_tracked_render_pass(RenderPassDescriptor {
                        label: Some("equipment refinement"),
                        color_attachments: &[Some(overwrite(&refinement.mask))],
                        depth_stencil_attachment: Some(RenderPassDepthStencilAttachment {
                            view: &depth.view,
                            depth_ops: None,
                            stencil_ops: None,
                        }),
                    });
                    refinement
                        .phase
                        .render(&mut pass, world, graph.view_entity());
                }
                graphics.draw(
                    context,
                    prefilter,
                    Pass::PrefilterRefinement,
                    overwrite(&refinement.filtered),
                    &[&refinement.mask],
                    &[],
                );
                graphics.draw(
                    context,
                    blur,
                    Pass::BlurRefinement,
                    overwrite(&refinement.blurred),
                    &[&refinement.filtered],
                    &[],
                );
                graphics.draw(
                    context,
                    horizontal,
                    Pass::BlurHorizontal,
                    overwrite(&refinement.aura_scratch),
                    &[&refinement.blurred],
                    // 0.72 and 1.10 texels of a 128x128 map, as on the web, in
                    // texels of this 512x256 one.
                    &[0.0, 0.72 * 4.0, 0.0],
                );
                graphics.draw(
                    context,
                    vertical,
                    Pass::BlurVertical,
                    overwrite(&refinement.aura),
                    &[&refinement.aura_scratch],
                    &[0.0, 1.10 * 2.0, 0.0],
                );
                graphics.draw(
                    context,
                    composite,
                    Pass::CompositeRefinement,
                    target.get_unsampled_color_attachment(Operations {
                        load: LoadOp::Load,
                        store: true,
                    }),
                    &[&refinement.blurred, &refinement.mask, &refinement.aura],
                    &[],
                );
            }
        }
        if let Some(pipeline) = effects.fxaa.and_then(|id| cache.get_render_pipeline(id)) {
            let write = target.post_process_write();
            graphics.draw(
                context,
                pipeline,
                Pass::Fxaa,
                overwrite(write.destination),
                &[write.source],
                &[],
            );
        }
        Ok(())
    }
}

#[derive(Default)]
struct WorldResolveNode(UpscalingNode);

impl ViewNode for WorldResolveNode {
    type ViewQuery = (
        &'static ViewTarget,
        &'static ViewUpscalingPipeline,
        Option<&'static ExtractedCamera>,
        Option<&'static QueuedEffects>,
    );

    fn run(
        &self,
        graph: &mut RenderGraphContext,
        context: &mut RenderContext,
        (target, default_pipeline, camera, effects): QueryItem<Self::ViewQuery>,
        world: &World,
    ) -> Result<(), NodeRunError> {
        if let Some(pipeline) = effects
            .and_then(|effects| effects.resolve)
            .and_then(|id| world.resource::<PipelineCache>().get_render_pipeline(id))
        {
            if let Some(ExtractedCamera {
                output_mode:
                    CameraOutputMode::Write {
                        color_attachment_load_op,
                        ..
                    },
                ..
            }) = camera
            {
                let output = RenderPassColorAttachment {
                    view: target.out_texture(),
                    resolve_target: None,
                    ops: Operations {
                        load: *color_attachment_load_op,
                        store: true,
                    },
                };
                world.resource::<GraphicsPipeline>().draw(
                    context,
                    pipeline,
                    Pass::Resolve,
                    output,
                    &[target.main_texture_view()],
                    &[],
                );
                return Ok(());
            }
        }
        self.0
            .run(graph, context, (target, default_pipeline, camera), world)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::{math::Vec3, prelude::Camera3dBundle, render::camera::RenderTarget};

    #[test]
    fn old_or_partial_config_inherits_web_defaults() {
        assert_eq!(
            toml::from_str::<GraphicsOptions>("").unwrap(),
            GraphicsOptions::default()
        );
        let options: GraphicsOptions = toml::from_str(
            "bloom_enabled = false\nbloom_level = 'default'\ncell_shade_level = 'anime'",
        )
        .unwrap();
        assert_eq!(
            options,
            GraphicsOptions {
                bloom_enabled: false,
                bloom_level: BloomLevel::Normal,
                cell_shade_enabled: false,
                cell_shade_level: CellShadeLevel::Anime,
                antialias_enabled: true,
                render_scale_level: RenderScaleLevel::Auto,
                view_distance_level: ViewDistanceLevel::Medium,
            }
        );
        assert_eq!(
            toml::from_str::<GraphicsOptions>(&toml::to_string(&options).unwrap()).unwrap(),
            options
        );
    }

    #[test]
    fn bloom_and_cel_presets_match_the_web_tuning() {
        assert_eq!(
            [
                BloomLevel::Subtle,
                BloomLevel::Normal,
                BloomLevel::Strong,
                BloomLevel::Intense
            ]
            .map(BloomLevel::parameters),
            [
                [0.35, 1.0, 0.92],
                [0.93, 1.48, 0.85],
                [0.75, 1.2, 0.82],
                [1.0, 1.4, 0.78]
            ]
        );
        assert_eq!(
            [
                CellShadeLevel::Soft,
                CellShadeLevel::Toon,
                CellShadeLevel::Anime
            ]
            .map(|level| level.parameters(0.01)),
            [
                [10.0, 0.30, 0.95, 0.45, 0.01],
                [8.0, 0.50, 0.90, 0.52, 0.01],
                [6.0, 0.60, 0.85, 0.60, 0.01]
            ]
        );
    }

    #[test]
    fn scaling_is_based_on_logical_pixels_and_auto_matches_the_display_up_to_2x() {
        let size = UVec2::new(1920, 1080);
        let scales = [
            RenderScaleLevel::Low,
            RenderScaleLevel::Native,
            RenderScaleLevel::Auto,
            RenderScaleLevel::High,
            RenderScaleLevel::Max,
        ];
        let ratios = scales.map(|level| level.pixel_ratio(2.0));
        assert_eq!(ratios, [0.75, 1.0, 2.0, 1.5, 2.0]);
        assert_eq!(
            ratios.map(|ratio| scene_size(size, 2.0, ratio, 8192)),
            [
                (720, 405),
                (960, 540),
                (1920, 1080),
                (1440, 810),
                (1920, 1080)
            ]
            .map(UVec2::from)
        );
        assert_eq!(RenderScaleLevel::Auto.pixel_ratio(1.25), 1.25);
        assert_eq!(RenderScaleLevel::Auto.pixel_ratio(3.0), 2.0);
        assert_eq!(
            scene_size(UVec2::new(5120, 1440), 1.0, 2.0, 8192),
            UVec2::new(8192, 2304)
        );
        assert_eq!(scene_size(UVec2::ONE, 2.0, 0.75, 8192), UVec2::ONE);
    }

    #[test]
    fn fxaa_respects_the_toggle_and_the_web_pixel_ratio_cutoff() {
        let mut options = GraphicsOptions::default();
        assert!(options.use_fxaa(1.5));
        assert!(!options.use_fxaa(2.0));
        options.render_scale_level = RenderScaleLevel::High;
        assert!(options.use_fxaa(2.0));
        options.antialias_enabled = false;
        assert!(!options.use_fxaa(2.0));
    }

    #[test]
    fn bloom_chain_halves_without_allocating_empty_targets() {
        assert_eq!(
            bloom_sizes(UVec2::new(101, 9)),
            [(51, 5), (25, 2), (12, 1), (6, 1), (3, 1), (1, 1)].map(UVec2::from)
        );
        assert_eq!(bloom_sizes(UVec2::ONE), [UVec2::ONE; BLOOM_MIPS + 1]);
    }

    #[test]
    fn live_distance_changes_the_window_camera_but_not_image_cameras() {
        let mut app = App::new();
        app.insert_resource(Config::default())
            .insert_resource(State::new(AppState::Game));
        install(&mut app);
        app.world.spawn((Window::default(), PrimaryWindow));
        let world_camera = app.world.spawn(Camera3dBundle::default()).id();
        let image_camera = app
            .world
            .spawn(Camera3dBundle {
                camera: Camera {
                    target: RenderTarget::Image(Default::default()),
                    ..Default::default()
                },
                ..Default::default()
            })
            .id();
        let far = |app: &App, entity| {
            let Projection::Perspective(projection) = app.world.get::<Projection>(entity).unwrap()
            else {
                panic!("expected perspective camera")
            };
            projection.far
        };
        for (level, expected) in [
            (ViewDistanceLevel::Medium, 550.0),
            (ViewDistanceLevel::Low, 430.0),
            (ViewDistanceLevel::High, 700.0),
            (ViewDistanceLevel::Ultra, 900.0),
        ] {
            app.world
                .resource_mut::<Config>()
                .graphics
                .options
                .view_distance_level = level;
            app.update();
            assert_eq!(far(&app, world_camera), expected);
            assert_eq!(far(&app, image_camera), 1000.0);
        }
    }

    #[test]
    fn dpi_only_change_uses_live_window_pixels() {
        let mut window = Window {
            resolution: (960.0_f32, 540.0_f32).into(),
            ..Default::default()
        };
        let options = GraphicsOptions::default();
        let before =
            WorldGraphicsView::for_window(&window, options, AppState::Game, 550.0).unwrap();
        window.resolution.set_scale_factor(2.0);
        let after = WorldGraphicsView::for_window(&window, options, AppState::Game, 550.0).unwrap();
        assert_eq!((window.width(), window.height()), (960.0, 540.0));
        assert_eq!(before.raster_size(8192), UVec2::new(960, 540));
        assert_eq!(after.window_physical_size, UVec2::new(1920, 1080));
        assert_eq!(after.raster_size(8192), after.window_physical_size);

        let native = GraphicsOptions {
            render_scale_level: RenderScaleLevel::Native,
            ..options
        };
        let native = WorldGraphicsView::for_window(&window, native, AppState::Game, 550.0).unwrap();
        assert_ne!(native.raster_size(8192), native.window_physical_size);
        assert_eq!(native.raster_size(8192), before.raster_size(8192));
    }

    #[test]
    fn cinematic_states_keep_the_authored_projection_in_both_worlds() {
        let mut app = App::new();
        app.insert_resource(Config::default());
        install(&mut app);
        app.world.spawn((Window::default(), PrimaryWindow));
        let camera = app.world.spawn(Camera3dBundle::default()).id();
        for (state, authored_far) in [
            (AppState::GameLogin, 1650.0),
            (AppState::GameCharacterSelect, 1200.0),
        ] {
            app.insert_resource(State::new(state));
            let mut projection = app.world.get_mut::<Projection>(camera).unwrap();
            let Projection::Perspective(projection) = &mut *projection else {
                panic!("expected perspective camera")
            };
            projection.far = authored_far;
            app.update();
            let Projection::Perspective(projection) = app.world.get::<Projection>(camera).unwrap()
            else {
                panic!("expected perspective camera")
            };
            assert_eq!(projection.far, authored_far);

            let view = WorldGraphicsView::for_window(
                &Window::default(),
                GraphicsOptions::default(),
                state,
                projection.far,
            )
            .unwrap();
            let original = Mat4::perspective_infinite_reverse_rh(
                projection.fov,
                projection.aspect_ratio,
                projection.near,
            );
            let mut rendered = original;
            apply_far_clip(&mut rendered, view.clip_far);
            assert_eq!(rendered, original);
        }
    }

    #[test]
    fn finite_reverse_z_clips_at_the_selected_far_plane() {
        let mut matrix = Mat4::perspective_infinite_reverse_rh(0.8, 1.33, 0.1);
        let point = Vec3::new(0.5, 0.5, -10.0);
        let before = matrix.project_point3(point);
        apply_far_clip(&mut matrix, Some(550.0));
        let after = matrix.project_point3(point);
        assert_eq!((after.x, after.y), (before.x, before.y));
        let depth = |z: f32| matrix.project_point3(Vec3::new(0.0, 0.0, -z)).z;
        assert!((depth(0.1) - 1.0).abs() < 1e-6);
        assert!(depth(549.0) > 0.0);
        assert!(depth(550.0).abs() < 1e-6);
        assert!(depth(551.0) < 0.0);
    }
}
