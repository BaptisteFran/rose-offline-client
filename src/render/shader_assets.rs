#[cfg(feature = "packed-assets")]
use std::{collections::HashMap, path::Path};

#[cfg(feature = "packed-assets")]
use anyhow::Context;
#[cfg(feature = "packed-assets")]
use bevy::{
    asset::Assets,
    prelude::{App, HandleUntyped, Shader},
};
#[cfg(feature = "packed-assets")]
use rose_file_readers::VirtualFilesystem;

#[cfg(feature = "packed-assets")]
use super::PackedShaders;
#[cfg(feature = "packed-assets")]
use crate::asset_source::read_native_asset;

// Keep the filenames for dev registration and packed preloading in one list.
macro_rules! define_shaders {
    ($($handle:ident => $path:literal),+ $(,)?) => {
        #[cfg(feature = "packed-assets")]
        const SHADER_PATHS: &[&str] = &[$($path),+];

        macro_rules! register_shader {
            $(
                ($app:ident, $handle) => {{
                    #[cfg(not(feature = "packed-assets"))]
                    ::bevy::asset::load_internal_asset!(
                        $app, $handle, $path, ::bevy::prelude::Shader::from_wgsl
                    );
                    #[cfg(feature = "packed-assets")]
                    $crate::render::shader_assets::register_packed_shader(
                        $app, $handle, file!(), $path
                    );
                }};
            )+
        }
    };
}

define_shaders! {
    DAMAGE_DIGIT_SHADER_HANDLE => "shaders/damage_digit.wgsl",
    EFFECT_MESH_MATERIAL_SHADER_HANDLE => "shaders/effect_mesh_material.wgsl",
    BLOOM_SHADER => "shaders/graphics_bloom.wgsl",
    POST_SHADER => "shaders/graphics_post.wgsl",
    OBJECT_MATERIAL_SHADER_HANDLE => "shaders/object_material.wgsl",
    PARTICLE_SHADER_HANDLE => "shaders/particle.wgsl",
    SKY_MATERIAL_SHADER_HANDLE => "shaders/sky_material.wgsl",
    TERRAIN_MATERIAL_SHADER_HANDLE => "shaders/terrain_material.wgsl",
    TRAIL_EFFECT_SHADER_HANDLE => "shaders/trail_effect.wgsl",
    WATER_MESH_MATERIAL_SHADER_HANDLE => "shaders/water_material.wgsl",
    WORLD_UI_SHADER_HANDLE => "shaders/world_ui.wgsl",
    ZONE_LIGHTING_SHADER_HANDLE => "shaders/zone_lighting.wgsl",
}

pub(super) use register_shader;

/// Loads all first-party WGSL sources before the render plugins are built.
#[cfg(feature = "packed-assets")]
pub(crate) fn load_packed_shaders(vfs: &VirtualFilesystem) -> anyhow::Result<PackedShaders> {
    let mut sources = HashMap::with_capacity(SHADER_PATHS.len());
    for &path in SHADER_PATHS {
        let native_path = format!("render/{path}");
        let source = String::from_utf8(read_native_asset(vfs, &native_path)?)
            .with_context(|| format!("shader {native_path} is not valid UTF-8"))?;
        sources.insert(path, source);
    }
    Ok(PackedShaders(sources))
}

#[cfg(feature = "packed-assets")]
pub(super) fn register_packed_shader(app: &mut App, handle: HandleUntyped, file: &str, path: &str) {
    let sources = app
        .world
        .get_resource::<PackedShaders>()
        .expect("insert PackedShaders before adding render plugins");
    let source = sources.0[path].clone();
    // Match Bevy's internal shader path: for shaders without a custom import it is their import ID.
    let virtual_path = Path::new(file).parent().unwrap().join(path);
    app.world.resource_mut::<Assets<Shader>>().set_untracked(
        handle,
        Shader::from_wgsl(source, virtual_path.to_string_lossy()),
    );
}

#[cfg(all(test, feature = "packed-assets"))]
mod tests {
    use bevy::{
        asset::{AddAsset, AssetPlugin},
        render::render_resource::ShaderImport,
    };
    use rose_file_readers::{VfsError, VfsFile, VfsPath, VirtualFilesystemDevice};

    use super::*;
    use crate::render::zone_lighting::{ZoneLightingPlugin, ZONE_LIGHTING_SHADER_HANDLE};

    const TEST_SOURCE: &str = "#define_import_path test::packed_shader\n";

    struct ShaderFixture {
        invalid_utf8: bool,
    }

    impl VirtualFilesystemDevice for ShaderFixture {
        fn open_file(&self, path: &VfsPath<'_>) -> anyhow::Result<VfsFile<'_>> {
            if !self.exists(path) {
                return Err(VfsError::FileNotFound(path.path().into()).into());
            }
            let bytes = if self.invalid_utf8 {
                b"\xff"
            } else {
                TEST_SOURCE.as_bytes()
            };
            Ok(VfsFile::View(bytes))
        }

        fn exists(&self, path: &VfsPath<'_>) -> bool {
            SHADER_PATHS.iter().any(|name| {
                path.path() == VfsPath::normalise_path(&format!("ROSEPORTAL/NATIVE/render/{name}"))
            })
        }
    }

    #[test]
    fn register_packed_shader_at_existing_identity() {
        let vfs = VirtualFilesystem::new(vec![Box::new(ShaderFixture {
            invalid_utf8: false,
        })]);
        let packed = load_packed_shaders(&vfs).unwrap();
        assert_eq!(packed.0.len(), SHADER_PATHS.len());

        let mut app = App::new();
        app.add_plugins(AssetPlugin::default())
            .add_asset::<Shader>()
            .insert_resource(packed)
            .add_plugins(ZoneLightingPlugin);

        let shader = app
            .world
            .resource::<Assets<Shader>>()
            .get(&ZONE_LIGHTING_SHADER_HANDLE.typed())
            .unwrap();
        assert_eq!(
            shader.path,
            Path::new(file!())
                .parent()
                .unwrap()
                .join("shaders/zone_lighting.wgsl")
                .to_string_lossy()
        );
        assert_eq!(
            shader.import_path,
            ShaderImport::Custom("test::packed_shader".into())
        );
    }

    #[test]
    fn packed_shader_loading_reports_missing_or_invalid_sources() {
        let empty_vfs = VirtualFilesystem::new(vec![]);
        let missing = load_packed_shaders(&empty_vfs).err().unwrap();
        assert!(missing.to_string().contains(SHADER_PATHS[0]));

        let invalid_vfs =
            VirtualFilesystem::new(vec![Box::new(ShaderFixture { invalid_utf8: true })]);
        let invalid = load_packed_shaders(&invalid_vfs).err().unwrap();
        assert!(invalid.to_string().contains(SHADER_PATHS[0]));
        assert!(invalid.to_string().contains("not valid UTF-8"));
    }
}
