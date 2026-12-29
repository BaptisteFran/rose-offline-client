use bevy::{
    prelude::{App, Plugin},
    render::{mesh::MeshVertexAttribute, render_resource::VertexFormat},
};

mod damage_digit_material;
mod damage_digit_pipeline;
mod damage_digit_render_data;
mod effect_mesh_material;
pub(crate) mod graphics_options;
mod object_material;
mod particle_material;
mod particle_pipeline;
mod particle_render_data;
mod shader_assets;
mod sky_material;
mod terrain_material;
mod trail_effect;
mod water_material;
mod world_ui;
mod zone_lighting;

#[cfg(feature = "packed-assets")]
pub(crate) use shader_assets::load_packed_shaders;

#[cfg(feature = "packed-assets")]
#[derive(bevy::prelude::Resource)]
pub(crate) struct PackedShaders(std::collections::HashMap<&'static str, String>);

pub const MESH_ATTRIBUTE_UV_1: MeshVertexAttribute =
    MeshVertexAttribute::new("Vertex_Uv2", 280035324, VertexFormat::Float32x2);

pub const MESH_ATTRIBUTE_UV_2: MeshVertexAttribute =
    MeshVertexAttribute::new("Vertex_Uv3", 2422131906, VertexFormat::Float32x2);

pub const MESH_ATTRIBUTE_UV_3: MeshVertexAttribute =
    MeshVertexAttribute::new("Vertex_Uv4", 519697814, VertexFormat::Float32x2);

pub use damage_digit_material::DamageDigitMaterial;
pub use damage_digit_render_data::DamageDigitRenderData;
pub use effect_mesh_material::{
    EffectMeshAnimationFlags, EffectMeshAnimationRenderState, EffectMeshMaterial,
};
pub use graphics_options::{
    BloomLevel, CellShadeLevel, GraphicsOptions, RenderScaleLevel, ViewDistanceLevel,
};
pub use object_material::{
    ObjectMaterial, ObjectMaterialBlend, ObjectMaterialClipFace, ObjectMaterialGlow,
};
pub use particle_material::ParticleMaterial;
pub use particle_render_data::{ParticleRenderBillboardType, ParticleRenderData};
pub use sky_material::SkyMaterial;
pub use terrain_material::{
    TerrainMaterial, TERRAIN_MATERIAL_MAX_TEXTURES, TERRAIN_MESH_ATTRIBUTE_TILE_INFO,
};
pub use trail_effect::TrailEffect;
pub use water_material::WaterMaterial;
pub use world_ui::WorldUiRect;
pub use zone_lighting::ZoneLighting;

use damage_digit_material::DamageDigitMaterialPlugin;
use damage_digit_pipeline::DamageDigitRenderPlugin;
use effect_mesh_material::EffectMeshMaterialPlugin;
use object_material::ObjectMaterialPlugin;
pub(crate) use object_material::RefinedPart;
use particle_material::ParticleMaterialPlugin;
use particle_pipeline::ParticleRenderPlugin;
use sky_material::SkyMaterialPlugin;
use terrain_material::TerrainMaterialPlugin;
use trail_effect::TrailEffectRenderPlugin;
use water_material::WaterMaterialPlugin;
use world_ui::WorldUiRenderPlugin;
use zone_lighting::ZoneLightingPlugin;

#[derive(Default)]
pub struct RoseRenderPlugin;

impl Plugin for RoseRenderPlugin {
    fn build(&self, app: &mut App) {
        let prepass_enabled = false;

        app.add_plugins((
            ZoneLightingPlugin,
            TerrainMaterialPlugin { prepass_enabled },
            EffectMeshMaterialPlugin { prepass_enabled },
            ObjectMaterialPlugin { prepass_enabled },
            WaterMaterialPlugin { prepass_enabled },
            ParticleMaterialPlugin,
            ParticleRenderPlugin,
            DamageDigitMaterialPlugin,
            DamageDigitRenderPlugin,
            SkyMaterialPlugin { prepass_enabled },
            TrailEffectRenderPlugin,
            WorldUiRenderPlugin,
        ));
    }
}

#[cfg(all(test, not(feature = "packed-assets")))]
mod refinement_test;
