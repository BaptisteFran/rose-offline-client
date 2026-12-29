use bevy::{
    asset::Handle,
    core_pipeline::core_3d::Opaque3d,
    ecs::{
        query::{QueryItem, ROQueryItem},
        system::{
            lifetimeless::{Read, SRes},
            SystemParam, SystemParamItem,
        },
    },
    math::Vec2,
    pbr::{
        AlphaMode, DrawPrepass, MaterialPipeline, MaterialPipelineKey, MeshPipelineKey,
        MeshUniform, RenderMaterials, SetMaterialBindGroup, SetMeshBindGroup, SetMeshViewBindGroup,
    },
    prelude::{
        AddAsset, App, Component, FromWorld, HandleUntyped, Material, MaterialPlugin, Mesh, Plugin,
        Query, Res, ResMut, Vec3, With, World,
    },
    reflect::{Reflect, TypeUuid},
    render::{
        extract_component::{ExtractComponent, ExtractComponentPlugin},
        mesh::{GpuBufferInfo, MeshVertexBufferLayout},
        prelude::Shader,
        render_asset::RenderAssets,
        render_phase::{
            DrawFunctions, PhaseItem, RenderCommand, RenderCommandResult, RenderPhase,
            SetItemPipeline, TrackedRenderPass,
        },
        render_resource::{
            encase::ShaderType, AsBindGroup, BindGroupLayout, BlendComponent, BlendFactor,
            BlendOperation, BlendState, CompareFunction, PipelineCache, RenderPipelineDescriptor,
            ShaderDefVal, ShaderRef, SpecializedMeshPipelineError, SpecializedMeshPipelines,
            TextureFormat,
        },
        texture::Image,
        view::{ExtractedView, VisibleEntities},
    },
};

use rose_file_readers::{ZscMaterialBlend, ZscMaterialGlow};

use crate::render::{
    shader_assets::register_shader,
    zone_lighting::{SetZoneLightingBindGroup, ZoneLightingUniformMeta},
    MESH_ATTRIBUTE_UV_1,
};

pub const OBJECT_MATERIAL_SHADER_HANDLE: HandleUntyped =
    HandleUntyped::weak_from_u64(Shader::TYPE_UUID, 0xb7ebbc00ea16d3c7);

#[derive(Default)]
pub struct ObjectMaterialPlugin {
    pub prepass_enabled: bool,
}

impl Plugin for ObjectMaterialPlugin {
    fn build(&self, app: &mut App) {
        register_shader!(app, OBJECT_MATERIAL_SHADER_HANDLE);

        app.add_plugins(ExtractComponentPlugin::<ObjectMaterialClipFace>::extract_visible());
        app.add_plugins(ExtractComponentPlugin::<RefinedPart>::extract_visible());

        app.register_type::<ObjectMaterial>();

        app.add_plugins(MaterialPlugin::<
            ObjectMaterial,
            DrawObjectMaterial,
            DrawPrepass<ObjectMaterial>,
        > {
            prepass_enabled: self.prepass_enabled,
            ..Default::default()
        });

        app.register_asset_reflect::<ObjectMaterial>();
        app.register_type::<ObjectMaterialClipFace>();
    }
}

#[derive(Copy, Clone, Component, Reflect)]
pub enum ObjectMaterialClipFace {
    First(u32),
    Last(u32),
}

impl ExtractComponent for ObjectMaterialClipFace {
    type Query = &'static Self;
    type Filter = With<Handle<ObjectMaterial>>;
    type Out = ObjectMaterialClipFace;

    fn extract_component(item: QueryItem<Self::Query>) -> Option<Self> {
        Some(*item)
    }
}

pub struct DrawObjectMesh;
impl<P: PhaseItem> RenderCommand<P> for DrawObjectMesh {
    type Param = SRes<RenderAssets<Mesh>>;
    type ItemWorldQuery = (Read<Handle<Mesh>>, Option<Read<ObjectMaterialClipFace>>);
    type ViewWorldQuery = ();

    #[inline]
    fn render<'w>(
        _: &P,
        _: ROQueryItem<'_, Self::ViewWorldQuery>,
        (mesh_handle, clip_face): ROQueryItem<'_, Self::ItemWorldQuery>,
        meshes: SystemParamItem<'w, '_, Self::Param>,
        pass: &mut TrackedRenderPass<'w>,
    ) -> RenderCommandResult {
        let (start_index_offset, end_index_offset) = if let Some(clip_face) = clip_face {
            match clip_face {
                ObjectMaterialClipFace::First(num_faces) => (num_faces * 3, 0),
                ObjectMaterialClipFace::Last(num_faces) => (0, num_faces * 3),
            }
        } else {
            (0, 0)
        };

        if let Some(gpu_mesh) = meshes.into_inner().get(mesh_handle) {
            pass.set_vertex_buffer(0, gpu_mesh.vertex_buffer.slice(..));
            match &gpu_mesh.buffer_info {
                GpuBufferInfo::Indexed {
                    buffer,
                    index_format,
                    count,
                } => {
                    let start_index = start_index_offset;
                    let end_index = *count - end_index_offset;
                    pass.set_index_buffer(buffer.slice(..), 0, *index_format);
                    pass.draw_indexed(start_index..end_index, 0, 0..1);
                }
                GpuBufferInfo::NonIndexed => {
                    let start_vertex = start_index_offset;
                    let end_vertex = gpu_mesh.vertex_count - end_index_offset;
                    pass.draw(start_vertex..end_vertex, 0..1);
                }
            }
            RenderCommandResult::Success
        } else {
            RenderCommandResult::Failure
        }
    }
}

type DrawObjectMaterial = (
    SetItemPipeline,
    SetMeshViewBindGroup<0>,
    SetMaterialBindGroup<ObjectMaterial, 1>,
    SetMeshBindGroup<2>,
    SetZoneLightingBindGroup<3>,
    DrawObjectMesh,
);

// Keep equipment separate from zone objects that also have ZSC glow metadata.
#[derive(Component, Clone, Copy, ExtractComponent)]
pub(crate) struct RefinedPart;

#[derive(SystemParam)]
pub(super) struct RefinementMeshes<'w, 's> {
    parts: Query<
        'w,
        's,
        (
            &'static Handle<ObjectMaterial>,
            &'static Handle<Mesh>,
            &'static MeshUniform,
        ),
        With<RefinedPart>,
    >,
    materials: Res<'w, RenderMaterials<ObjectMaterial>>,
    meshes: Res<'w, RenderAssets<Mesh>>,
    draw: Res<'w, DrawFunctions<Opaque3d>>,
    pipeline: Res<'w, MaterialPipeline<ObjectMaterial>>,
    pipelines: ResMut<'w, SpecializedMeshPipelines<MaterialPipeline<ObjectMaterial>>>,
}

impl RefinementMeshes<'_, '_> {
    // Reuse the exact skinning, geometry, material and view bindings of the
    // original mesh. The mask has its own render list and never writes depth.
    pub(super) fn queue(
        &mut self,
        cache: &PipelineCache,
        view: &ExtractedView,
        visible: &VisibleEntities,
    ) -> RenderPhase<Opaque3d> {
        let mut phase = RenderPhase::default();
        if self.parts.is_empty() {
            return phase;
        }
        let draw_function = self.draw.read().id::<DrawObjectMaterial>();
        let range = view.rangefinder3d();
        for &entity in &visible.entities {
            let Ok((material, mesh, uniform)) = self.parts.get(entity) else {
                continue;
            };
            let (Some(material), Some(mesh)) =
                (self.materials.get(material), self.meshes.get(mesh))
            else {
                continue;
            };
            let key = MaterialPipelineKey {
                mesh_key: MeshPipelineKey::from_primitive_topology(mesh.primitive_topology),
                bind_group_data: ObjectMaterialKey {
                    refine_mask: true,
                    ..material.key.clone()
                },
            };
            match self
                .pipelines
                .specialize(cache, &self.pipeline, key, &mesh.layout)
            {
                Ok(pipeline) => phase.add(Opaque3d {
                    entity,
                    pipeline,
                    draw_function,
                    distance: range.distance(&uniform.transform),
                }),
                Err(error) => log::error!("Failed to prepare refinement mask: {error}"),
            }
        }
        // Blend translucent pieces back to front against the existing scene depth.
        phase
            .items
            .sort_unstable_by(|a, b| a.distance.total_cmp(&b.distance));
        phase
    }
}

// NOTE: These must match the bit flags in shaders/object_material.wgsl!
bitflags::bitflags! {
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    #[repr(transparent)]
    pub struct ObjectMaterialFlags: u32 {
        const ALPHA_MODE_OPAQUE          = (1 << 0);
        const ALPHA_MODE_MASK            = (1 << 1);
        const ALPHA_MODE_BLEND           = (1 << 2);
        const HAS_ALPHA_VALUE            = (1 << 3);
        const SPECULAR                   = (1 << 4);
        const NONE                       = 0;
    }
}

#[derive(Clone, ShaderType)]
pub struct ObjectMaterialUniformData {
    pub flags: u32,
    pub alpha_cutoff: f32,
    pub alpha_value: f32,
    pub lightmap_uv_offset: Vec2,
    pub lightmap_uv_scale: f32,
    pub opacity: f32,
    pub refine_colour: Vec3,
    pub refine_grade: f32,
}

impl From<&ObjectMaterial> for ObjectMaterialUniformData {
    fn from(material: &ObjectMaterial) -> ObjectMaterialUniformData {
        let mut flags = ObjectMaterialFlags::NONE;
        let mut alpha_cutoff = 0.5;
        let mut alpha_value = 1.0;

        if material.specular_texture.is_some() {
            flags |= ObjectMaterialFlags::ALPHA_MODE_OPAQUE | ObjectMaterialFlags::SPECULAR;
            alpha_cutoff = 1.0;
        } else {
            if material.alpha_enabled {
                flags |= ObjectMaterialFlags::ALPHA_MODE_BLEND;

                if let Some(alpha_ref) = material.alpha_test {
                    flags |= ObjectMaterialFlags::ALPHA_MODE_MASK;
                    alpha_cutoff = alpha_ref;
                }
            } else {
                flags |= ObjectMaterialFlags::ALPHA_MODE_OPAQUE;
            }

            if let Some(material_alpha_value) = material.alpha_value {
                if material_alpha_value == 1.0 {
                    flags |= ObjectMaterialFlags::ALPHA_MODE_OPAQUE;
                } else {
                    flags |= ObjectMaterialFlags::HAS_ALPHA_VALUE;
                    alpha_value = material_alpha_value;
                }
            }
        }

        let (refine_colour, refine_grade) = match material.glow {
            Some(ObjectMaterialGlow::Refinement(colour, grade)) if grade != 0 => {
                (colour, f32::from(grade.min(9)))
            }
            Some(ObjectMaterialGlow::Texture(colour)) => (colour, 0.0),
            _ => (Vec3::ZERO, 0.0),
        };
        ObjectMaterialUniformData {
            flags: flags.bits(),
            alpha_cutoff,
            alpha_value,
            lightmap_uv_offset: material.lightmap_uv_offset,
            lightmap_uv_scale: material.lightmap_uv_scale,
            opacity: material.opacity,
            refine_colour,
            refine_grade,
        }
    }
}

#[derive(Copy, Clone, Debug, Default, Reflect)]
pub enum ObjectMaterialBlend {
    #[default]
    Normal,
    Lighten,
}

impl From<ZscMaterialBlend> for ObjectMaterialBlend {
    fn from(zsc: ZscMaterialBlend) -> Self {
        match zsc {
            ZscMaterialBlend::Normal => ObjectMaterialBlend::Normal,
            ZscMaterialBlend::Lighten => ObjectMaterialBlend::Lighten,
        }
    }
}

#[derive(Copy, Clone, Debug, Reflect)]
pub enum ObjectMaterialGlow {
    Simple(Vec3),
    Light(Vec3),
    Texture(Vec3),
    // Grade-weighted texture mask and the equipment's visible refinement level.
    Refinement(Vec3, u8),
    TextureLight(Vec3),
    Alpha(Vec3),
}

impl From<ZscMaterialGlow> for ObjectMaterialGlow {
    fn from(zsc: ZscMaterialGlow) -> Self {
        match zsc {
            ZscMaterialGlow::Simple(value) => {
                ObjectMaterialGlow::Simple(Vec3::new(value.x, value.y, value.z))
            }
            ZscMaterialGlow::Light(value) => {
                ObjectMaterialGlow::Light(Vec3::new(value.x, value.y, value.z))
            }
            ZscMaterialGlow::Texture(value) => {
                ObjectMaterialGlow::Texture(Vec3::new(value.x, value.y, value.z))
            }
            ZscMaterialGlow::TextureLight(value) => {
                ObjectMaterialGlow::TextureLight(Vec3::new(value.x, value.y, value.z))
            }
            ZscMaterialGlow::Alpha(value) => {
                ObjectMaterialGlow::Alpha(Vec3::new(value.x, value.y, value.z))
            }
        }
    }
}

#[derive(Debug, Clone, TypeUuid, Reflect, AsBindGroup)]
#[uniform(0, ObjectMaterialUniformData)]
#[bind_group_data(ObjectMaterialKey)]
#[uuid = "62a496fa-33e8-41a8-9a44-237d70214227"]
pub struct ObjectMaterial {
    #[texture(1)]
    #[sampler(2)]
    pub base_texture: Option<Handle<Image>>,

    #[texture(3)]
    #[sampler(4)]
    pub lightmap_texture: Option<Handle<Image>>,
    pub lightmap_uv_offset: Vec2,
    pub lightmap_uv_scale: f32,

    #[texture(5)]
    #[sampler(6)]
    pub specular_texture: Option<Handle<Image>>,

    pub alpha_value: Option<f32>,
    pub opacity: f32,
    pub alpha_enabled: bool,
    pub alpha_test: Option<f32>,
    pub two_sided: bool,
    pub z_test_enabled: bool,
    pub z_write_enabled: bool,
    pub skinned: bool,
    pub blend: ObjectMaterialBlend,
    pub glow: Option<ObjectMaterialGlow>,
}

#[derive(Clone)]
pub struct ObjectMaterialPipelineData {
    pub zone_lighting_layout: BindGroupLayout,
}

impl FromWorld for ObjectMaterialPipelineData {
    fn from_world(world: &mut World) -> Self {
        ObjectMaterialPipelineData {
            zone_lighting_layout: world
                .resource::<ZoneLightingUniformMeta>()
                .bind_group_layout
                .clone(),
        }
    }
}

impl Material for ObjectMaterial {
    type PipelineData = ObjectMaterialPipelineData;

    fn vertex_shader() -> ShaderRef {
        OBJECT_MATERIAL_SHADER_HANDLE.typed().into()
    }

    fn fragment_shader() -> ShaderRef {
        OBJECT_MATERIAL_SHADER_HANDLE.typed().into()
    }

    fn prepass_fragment_shader() -> ShaderRef {
        OBJECT_MATERIAL_SHADER_HANDLE.typed().into()
    }

    fn prepass_vertex_shader() -> ShaderRef {
        OBJECT_MATERIAL_SHADER_HANDLE.typed().into()
    }

    fn alpha_mode(&self) -> bevy::prelude::AlphaMode {
        if self.opacity < 1.0 {
            return AlphaMode::Blend;
        }

        let mut alpha_mode;

        if self.specular_texture.is_some() {
            alpha_mode = AlphaMode::Opaque;
        } else {
            if self.alpha_enabled {
                alpha_mode = AlphaMode::Blend;

                if let Some(alpha_ref) = self.alpha_test {
                    alpha_mode = AlphaMode::Mask(alpha_ref);
                }
            } else {
                alpha_mode = AlphaMode::Opaque;
            }

            if let Some(material_alpha_value) = self.alpha_value {
                if material_alpha_value == 1.0 {
                    alpha_mode = AlphaMode::Opaque;
                } else {
                    alpha_mode = AlphaMode::Blend;
                }
            }
        }

        alpha_mode
    }

    fn specialize(
        object_material_pipeline_data: &bevy::pbr::MaterialPipeline<Self>,
        descriptor: &mut RenderPipelineDescriptor,
        layout: &MeshVertexBufferLayout,
        key: bevy::pbr::MaterialPipelineKey<Self>,
    ) -> Result<(), SpecializedMeshPipelineError> {
        descriptor
            .depth_stencil
            .as_mut()
            .unwrap()
            .depth_write_enabled = key.bind_group_data.z_write_enabled;

        if !key.bind_group_data.z_test_enabled {
            descriptor.depth_stencil.as_mut().unwrap().depth_compare = CompareFunction::Always;
        }

        if key.bind_group_data.two_sided {
            descriptor.primitive.cull_mode = None;
        }

        let mut vertex_attributes = vec![
            Mesh::ATTRIBUTE_POSITION.at_shader_location(0),
            Mesh::ATTRIBUTE_NORMAL.at_shader_location(1),
            Mesh::ATTRIBUTE_UV_0.at_shader_location(2),
        ];

        if key.bind_group_data.has_lightmap {
            descriptor
                .vertex
                .shader_defs
                .push(ShaderDefVal::Bool("VERTEX_UVS_LIGHTMAP".into(), true));

            if let Some(fragment) = descriptor.fragment.as_mut() {
                fragment
                    .shader_defs
                    .push(ShaderDefVal::Bool("VERTEX_UVS_LIGHTMAP".into(), true));
            }

            vertex_attributes.push(MESH_ATTRIBUTE_UV_1.at_shader_location(3));
        } else if let Some(fragment) = descriptor.fragment.as_mut() {
            fragment
                .shader_defs
                .push(ShaderDefVal::Bool("ZONE_LIGHTING_CHARACTER".into(), true));
        }

        if layout.contains(Mesh::ATTRIBUTE_JOINT_INDEX)
            && layout.contains(Mesh::ATTRIBUTE_JOINT_WEIGHT)
        {
            vertex_attributes.push(Mesh::ATTRIBUTE_JOINT_INDEX.at_shader_location(4));
            vertex_attributes.push(Mesh::ATTRIBUTE_JOINT_WEIGHT.at_shader_location(5));
        }

        descriptor.vertex.buffers = vec![layout.get_layout(&vertex_attributes)?];

        if key.mesh_key.contains(MeshPipelineKey::DEPTH_PREPASS)
            || key.mesh_key.contains(MeshPipelineKey::NORMAL_PREPASS)
        {
            return Ok(());
        }

        descriptor.layout.insert(
            3,
            object_material_pipeline_data
                .data
                .zone_lighting_layout
                .clone(),
        );

        if let Some(fragment) = descriptor.fragment.as_mut() {
            if key.bind_group_data.refine_mask {
                let mask = ShaderDefVal::Bool("REFINE_MASK".into(), true);
                descriptor.vertex.shader_defs.push(mask.clone());
                fragment.shader_defs.push(mask);
                descriptor
                    .depth_stencil
                    .as_mut()
                    .unwrap()
                    .depth_write_enabled = false;
                fragment.entry_point = "refine_mask".into();
            }
            for color_target_state in fragment.targets.iter_mut().filter_map(|x| x.as_mut()) {
                if key.bind_group_data.refine_mask {
                    color_target_state.format = TextureFormat::Rgba8Unorm;
                }
                color_target_state.blend = Some(BlendState {
                    color: BlendComponent {
                        src_factor: BlendFactor::SrcAlpha,
                        dst_factor: BlendFactor::OneMinusSrcAlpha,
                        operation: BlendOperation::Add,
                    },
                    alpha: BlendComponent {
                        // The refinement composite needs surface coverage, not alpha squared.
                        src_factor: if key.bind_group_data.refine_mask {
                            BlendFactor::One
                        } else {
                            BlendFactor::SrcAlpha
                        },
                        dst_factor: BlendFactor::OneMinusSrcAlpha,
                        operation: BlendOperation::Add,
                    },
                });
            }
        }

        Ok(())
    }
}

impl Default for ObjectMaterial {
    fn default() -> Self {
        Self {
            base_texture: None,
            alpha_value: None,
            opacity: 1.0,
            alpha_enabled: false,
            alpha_test: None,
            two_sided: false,
            z_test_enabled: true,
            z_write_enabled: true,
            specular_texture: None,
            skinned: false,
            blend: ObjectMaterialBlend::Normal,
            glow: None,
            lightmap_texture: None,
            lightmap_uv_offset: Vec2::new(0.0, 0.0),
            lightmap_uv_scale: 1.0,
        }
    }
}

#[derive(Clone, PartialEq, Eq, Hash)]
pub struct ObjectMaterialKey {
    refine_mask: bool,
    has_lightmap: bool,
    two_sided: bool,
    z_test_enabled: bool,
    z_write_enabled: bool,
}

impl From<&ObjectMaterial> for ObjectMaterialKey {
    fn from(material: &ObjectMaterial) -> Self {
        ObjectMaterialKey {
            refine_mask: false,
            has_lightmap: material.lightmap_texture.is_some(),
            two_sided: material.two_sided,
            z_test_enabled: material.z_test_enabled,
            z_write_enabled: material.z_write_enabled && material.opacity >= 1.0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_graded_equipment_animates_the_texture_mask() {
        let uniform = |glow| {
            ObjectMaterialUniformData::from(&ObjectMaterial {
                glow: Some(glow),
                ..Default::default()
            })
        };
        let colour = Vec3::new(0.7, 0.4, 0.1);
        let texture = uniform(ObjectMaterialGlow::Texture(colour));
        assert_eq!(texture.refine_colour, colour);
        assert_eq!(texture.refine_grade, 0.0);
        let plain = uniform(ObjectMaterialGlow::Refinement(colour, 0));
        assert_eq!(plain.refine_colour, Vec3::ZERO);
        assert_eq!(plain.refine_grade, 0.0);
        for grade in 1..=10 {
            let mask = uniform(ObjectMaterialGlow::Refinement(colour, grade));
            assert_eq!(mask.refine_colour, colour);
            assert_eq!(mask.refine_grade, f32::from(grade.min(9)));
        }
    }
}
