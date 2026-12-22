use std::time::Instant;

use bevy::{
    prelude::{
        AssetServer, Assets, Camera, Camera3d, Commands, ComputedVisibility, Entity,
        GlobalTransform, Image, Query, Res, Resource, Vec3, With,
    },
    render::camera::RenderTarget,
};
use bevy_egui::{egui, EguiContexts};
use rose_file_readers::VirtualFilesystem;

use crate::{
    components::{ChatBubble, ClientEntity, ClientEntityType, ModelHeight},
    resources::UiTexture,
};

const BACKGROUNDS: [&str; 2] = [
    "3DDATA/CONTROL/RES/CHATBOX02.TGA", // 179 × 30, one line
    "3DDATA/CONTROL/RES/CHATBOX01.TGA", // 179 × 50, two lines
];
const WIDTH: f32 = 179.0;
const HEIGHTS: [f32; 2] = [30.0, 50.0];
const PADDING: f32 = 4.0;
const HEAD_GAP: f32 = 20.0;
const NAME_BOX_HEIGHT: f32 = 48.0;
const MAX_VISIBLE: usize = 100;

#[derive(Resource)]
pub(crate) struct ChatBubbleTextures([Option<UiTexture>; 2]);

impl ChatBubbleTextures {
    pub(crate) fn load(
        vfs: &VirtualFilesystem,
        assets: &AssetServer,
        egui: &mut EguiContexts,
    ) -> Self {
        Self(BACKGROUNDS.map(|path| {
            if !vfs.exists(path) {
                return None;
            }
            let handle = assets.load(path);
            let texture_id = egui.add_image(handle.clone_weak());
            Some(UiTexture {
                handle,
                texture_id,
                size: None,
            })
        }))
    }
}

fn screen_anchor(ndc: Vec3, screen: egui::Rect) -> Option<egui::Pos2> {
    if !ndc.is_finite() || !(0.0..=1.0).contains(&ndc.z) || ndc.truncate().abs().max_element() > 1.0
    {
        return None;
    }
    Some(
        screen.min
            + egui::vec2(
                (1.0 + ndc.x) * screen.width() / 2.0,
                (1.0 - ndc.y) * screen.height() / 2.0,
            ),
    )
}

fn paint_bubble(
    ctx: &egui::Context,
    painter: &egui::Painter,
    bottom: egui::Pos2,
    text: &str,
    textures: [Option<egui::TextureId>; 2],
) {
    let mut job = egui::text::LayoutJob::simple(
        text.to_owned(),
        egui::FontId::proportional(14.0),
        egui::Color32::BLACK,
        WIDTH - 2.0 * PADDING,
    );
    job.wrap.max_rows = 2;
    let galley = ctx.fonts(|fonts| fonts.layout_job(job));
    let kind = usize::from(galley.rows.len() > 1);
    let height = HEIGHTS[kind];
    let rect = egui::Rect::from_min_size(
        bottom - egui::vec2(WIDTH / 2.0, height),
        egui::vec2(WIDTH, height),
    );
    if let Some(texture) = textures[kind] {
        painter.image(
            texture,
            rect,
            egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)),
            egui::Color32::WHITE,
        );
    } else {
        painter.rect(
            rect,
            5.0,
            egui::Color32::WHITE,
            egui::Stroke::new(1.0_f32, egui::Color32::GRAY),
        );
    }
    painter
        .with_clip_rect(rect)
        .galley(rect.min + egui::vec2(PADDING, PADDING), galley);
}

pub(crate) fn ui_chat_bubble_system(
    mut commands: Commands,
    mut egui: EguiContexts,
    textures: Option<Res<ChatBubbleTextures>>,
    images: Res<Assets<Image>>,
    cameras: Query<(&Camera, &GlobalTransform), With<Camera3d>>,
    speakers: Query<(
        Entity,
        &ChatBubble,
        &ClientEntity,
        &GlobalTransform,
        &ComputedVisibility,
        Option<&ModelHeight>,
    )>,
) {
    if speakers.is_empty() {
        return;
    }
    let world_camera = cameras
        .iter()
        .find(|(camera, _)| camera.is_active && matches!(camera.target, RenderTarget::Window(_)));
    let now = Instant::now();
    let ctx = egui.ctx_mut();
    let screen = ctx.screen_rect();
    let mut visible = Vec::new();
    for (entity, bubble, client_entity, transform, visibility, model_height) in &speakers {
        if bubble.is_expired(now) {
            commands.entity(entity).remove::<ChatBubble>();
            continue;
        }
        let Some((camera, view)) = world_camera else {
            continue;
        };
        if !visibility.is_visible_in_hierarchy() {
            continue;
        }
        let height = model_height.map_or(1.8, |height| height.height);
        let head = transform.transform_point(Vec3::Y * height);
        let Some(ndc) = camera.world_to_ndc(view, head) else {
            continue;
        };
        let Some(mut bottom) = screen_anchor(ndc, screen) else {
            continue;
        };
        bottom.y -= HEAD_GAP;
        if matches!(
            client_entity.entity_type,
            ClientEntityType::Character | ClientEntityType::Npc
        ) {
            bottom.y -= NAME_BOX_HEIGHT;
        }
        visible.push((ndc.z, bottom, bubble.text.as_str()));
    }

    let textures = std::array::from_fn(|i| {
        let texture = textures.as_ref()?.0[i].as_ref()?;
        images
            .contains(&texture.handle)
            .then_some(texture.texture_id)
    });
    // Draw the nearest bubbles last, before the HUD is composed over this layer.
    visible.sort_unstable_by(|a, b| b.0.total_cmp(&a.0));
    let painter = ctx.layer_painter(egui::LayerId::background());
    for (_, bottom, text) in visible.into_iter().take(MAX_VISIBLE).rev() {
        paint_bubble(ctx, &painter, bottom, text, textures);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn anchors_follow_screen_coordinates_and_hide_offscreen_speakers() {
        let screen = egui::Rect::from_min_size(egui::pos2(10.0, 20.0), egui::vec2(800.0, 600.0));
        assert_eq!(
            screen_anchor(Vec3::new(0.5, 0.5, 0.75), screen),
            Some(egui::pos2(610.0, 170.0))
        );
        for ndc in [
            Vec3::new(1.01, 0.0, 0.5),
            Vec3::new(0.0, 0.0, -0.5),
            Vec3::splat(f32::NAN),
        ] {
            assert_eq!(screen_anchor(ndc, screen), None);
        }
    }

    #[test]
    fn game_ui_paints_a_live_speaker_and_removes_expired_bubbles() {
        use std::time::Duration;

        use bevy::{
            asset::AssetPlugin,
            prelude::{
                AddAsset, App, Camera3dBundle, Mesh, MinimalPlugins, PreUpdate, Projection,
                SpatialBundle, Transform, Update,
            },
            render::{
                camera::{camera_system, ManualTextureViews},
                view::VisibilityPlugin,
            },
            window::{PrimaryWindow, Window, WindowCreated, WindowResized},
        };
        use bevy_egui::{EguiContext, EguiUserTextures};

        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default(), VisibilityPlugin))
            .add_asset::<Image>()
            .add_asset::<Mesh>()
            .init_resource::<EguiUserTextures>()
            .init_resource::<ManualTextureViews>()
            .add_event::<WindowCreated>()
            .add_event::<WindowResized>()
            .add_systems(PreUpdate, camera_system::<Projection>)
            .add_systems(Update, ui_chat_bubble_system);
        let ctx = egui::Context::default();
        let mut window_context = EguiContext::default();
        *window_context.get_mut() = ctx.clone();
        app.world
            .spawn((Window::default(), PrimaryWindow, window_context));
        app.world.spawn(Camera3dBundle::default());
        let transform = Transform::from_xyz(0.0, -1.8, -8.0);
        let speaker = app
            .world
            .spawn((
                SpatialBundle {
                    transform,
                    global_transform: transform.into(),
                    ..Default::default()
                },
                ClientEntity::new(
                    crate::components::ClientEntityId(1),
                    ClientEntityType::Character,
                ),
            ))
            .id();
        app.update(); // Populate the camera projection and inherited visibility.
        let frame = |app: &mut App| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(800.0, 600.0),
                    )),
                    ..Default::default()
                },
                |_| app.update(),
            )
        };
        app.world
            .entity_mut(speaker)
            .insert(ChatBubble::new("Bonjour", Instant::now()).unwrap());
        let output = frame(&mut app);
        assert!(output
            .shapes
            .iter()
            .any(|shape| matches!(&shape.1, egui::Shape::Text(text)
            if text.galley.job.text == "Bonjour" && text.pos.y < 300.0)));

        app.world.entity_mut(speaker).insert(
            ChatBubble::new("Ancien message", Instant::now() - Duration::from_secs(5)).unwrap(),
        );
        assert!(frame(&mut app).shapes.is_empty());
        assert!(app.world.get::<ChatBubble>(speaker).is_none());
    }

    #[test]
    fn paints_original_background_sizes_and_limits_text_to_two_lines() {
        let ctx = egui::Context::default();
        let textures = [
            Some(egui::TextureId::User(1)),
            Some(egui::TextureId::User(2)),
        ];
        for (text, kind) in [("Bonjour".to_owned(), 0), ("Long message é ".repeat(12), 1)] {
            let bottom = egui::pos2(200.0, 200.0);
            let output = ctx.run(egui::RawInput::default(), |ctx| {
                let painter = ctx.layer_painter(egui::LayerId::background());
                paint_bubble(ctx, &painter, bottom, &text, textures);
            });
            assert!(output.shapes.iter().any(|shape| matches!(&shape.1, egui::Shape::Mesh(mesh)
                if Some(mesh.texture_id) == textures[kind] && mesh.calc_bounds().size() == egui::vec2(WIDTH, HEIGHTS[kind]))));
            assert!(output
                .shapes
                .iter()
                .any(|shape| matches!(&shape.1, egui::Shape::Text(text)
                if text.galley.rows.len() == kind + 1)));
        }
    }
}
