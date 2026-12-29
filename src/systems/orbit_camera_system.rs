use std::time::Duration;

use crate::{
    components::{
        COLLISION_FILTER_COLLIDABLE, COLLISION_FILTER_MOVEABLE, COLLISION_GROUP_PHYSICS_TOY,
    },
    player_audit::{self, LocalPlayerAction},
    rmlui::RmlUiPort,
};
use bevy::{
    input::{
        mouse::{MouseMotion, MouseScrollUnit, MouseWheel},
        Input,
    },
    math::{Quat, Vec2, Vec3},
    prelude::{
        Component, Entity, EventReader, Events, GlobalTransform, KeyCode, Local, MouseButton,
        Query, Res, ResMut, Time, Transform, With,
    },
    window::{CursorGrabMode, PrimaryWindow, Window},
};
use bevy_egui::EguiContexts;
use bevy_rapier3d::{
    plugin::RapierContext,
    prelude::{Collider, CollisionGroups, QueryFilter},
};
use dolly::prelude::{Arm, CameraRig, LeftHanded, Position, Smooth, YawPitch};
use glam::EulerRot;

use super::rosebrowser_controls::{shortcut_modifier, DirectionKeys, RoseBrowserInput};

#[derive(Component)]
pub struct OrbitCamera {
    pub rig: CameraRig<LeftHanded>,
    pub has_initial_position: bool,
    pub follow_entity: Entity,
    pub follow_offset: Vec3,
    pub follow_distance: f32,
    pub min_distance: f32,
    pub max_distance: f32,
    pub current_distance: ExpSmoothed<f32>,
}

impl OrbitCamera {
    pub fn new(follow_entity: Entity, follow_offset: Vec3, follow_distance: f32) -> Self {
        Self {
            rig: CameraRig::builder()
                .with(Position::new(Vec3::new(0.0, 0.0, 0.0)))
                .with(YawPitch::new().yaw_degrees(45.0).pitch_degrees(-30.0))
                .with(Smooth::new_position_rotation(1.0, 1.0))
                .with(Arm::new(Vec3::Z * 4.0))
                .build(),
            has_initial_position: false,
            follow_entity,
            follow_offset,
            follow_distance,
            min_distance: 2.0,
            max_distance: 40.0,
            current_distance: Default::default(),
        }
    }
}

#[derive(Default)]
pub struct CameraControlState {
    is_dragging: bool,
    arrows: DirectionKeys,
    orbiting: bool,
    last_zoom: Option<Duration>,
}

fn orbit_dragging(
    was_dragging: bool,
    right_pressed: bool,
    right_just_pressed: bool,
    over_world: bool,
    input_enabled: bool,
) -> bool {
    input_enabled && right_pressed && (was_dragging || (right_just_pressed && over_world))
}

fn zoom_scale(steps: f32) -> f32 {
    0.95_f32.powf(steps.clamp(-40.0, 40.0))
}

#[allow(clippy::too_many_arguments)]
pub fn orbit_camera_system(
    mut control_state: Local<CameraControlState>,
    mut query: Query<(&mut OrbitCamera, &mut Transform)>,
    query_global_transform: Query<&GlobalTransform>,
    mut mouse_motion_events: EventReader<MouseMotion>,
    mut mouse_wheel_reader: EventReader<MouseWheel>,
    mut query_window: Query<(Entity, &mut Window), With<PrimaryWindow>>,
    mut egui_ctx: EguiContexts,
    mouse_buttons: Res<Input<MouseButton>>,
    keyboard: Res<Input<KeyCode>>,
    controls: Res<RoseBrowserInput>,
    time: Res<Time>,
    rapier_context: Res<RapierContext>,
    rml_ui: Option<Res<RmlUiPort>>,
    mut audit: Option<ResMut<Events<LocalPlayerAction>>>,
) {
    // Drain every frame, including when UI or window focus blocks the camera.
    let drag_delta: Vec2 = mouse_motion_events.iter().map(|event| event.delta).sum();
    let Ok((window_entity, mut window)) = query_window.get_single_mut() else {
        mouse_wheel_reader.clear();
        *control_state = CameraControlState::default();
        return;
    };
    let wheel_steps: f32 = mouse_wheel_reader
        .iter()
        .filter(|event| event.window == window_entity && event.y.is_finite())
        .map(|event| match event.unit {
            MouseScrollUnit::Line => event.y,
            MouseScrollUnit::Pixel => event.y / 60.0,
        })
        .sum();
    let orbit_available = query
        .get_single()
        .is_ok_and(|(camera, _)| camera.has_initial_position);
    let input_available = window.focused && orbit_available;
    let pointer_enabled = input_available && !controls.pointer_blocked;
    let over_world = window.cursor_position().is_some()
        && !controls.touch_blocks_pointer()
        && !rml_ui.is_some_and(|ui| ui.pointer_over_ui())
        && egui_ctx
            .try_ctx_for_window_mut(window_entity)
            .is_some_and(|ctx| !ctx.wants_pointer_input() && !ctx.is_pointer_over_area());
    let was_dragging = control_state.is_dragging;
    let can_grab = window.cursor.grab_mode == CursorGrabMode::None;
    control_state.is_dragging = orbit_dragging(
        was_dragging,
        mouse_buttons.pressed(MouseButton::Right),
        mouse_buttons.just_pressed(MouseButton::Right),
        over_world && can_grab,
        pointer_enabled,
    );
    if was_dragging != control_state.is_dragging {
        window.cursor.grab_mode = if control_state.is_dragging {
            CursorGrabMode::Confined
        } else {
            CursorGrabMode::None
        };
    }
    let arrow_axes = control_state.arrows.axes(
        &keyboard,
        [KeyCode::Left, KeyCode::Right, KeyCode::Down, KeyCode::Up],
        input_available && !controls.keyboard_blocked && !shortcut_modifier(&keyboard),
    );

    let Ok((mut orbit_camera, mut camera_transform)) = query.get_single_mut() else {
        return;
    };

    // If the camera has not had its initial position yet, move straight to entity
    if !orbit_camera.has_initial_position {
        if let Ok(follow_transform) = query_global_transform.get(orbit_camera.follow_entity) {
            orbit_camera.rig = CameraRig::builder()
                .with(Position::new(follow_transform.translation()))
                .with(YawPitch::new().yaw_degrees(45.0).pitch_degrees(-30.0))
                .with(Smooth::new_position_rotation(1.0, 1.0))
                .with(Arm::new(Vec3::Z * orbit_camera.follow_distance))
                .build();
            orbit_camera.has_initial_position = true;
        }

        return;
    }

    // Follow target
    let mut camera_collide_distance = orbit_camera.max_distance;

    if let Ok(follow_transform) = query_global_transform.get(orbit_camera.follow_entity) {
        let follow_position = follow_transform.translation() + orbit_camera.follow_offset;
        orbit_camera.rig.driver_mut::<Position>().position = follow_position;

        // Camera collision
        if let Some(ray_direction) =
            (camera_transform.translation - follow_position).try_normalize()
        {
            let ball_radius = 0.5;
            if let Some((_, distance)) = rapier_context.cast_shape(
                follow_position + ray_direction * ball_radius,
                Quat::default(),
                ray_direction,
                &Collider::ball(ball_radius),
                orbit_camera.max_distance,
                QueryFilter::new().groups(CollisionGroups::new(
                    COLLISION_FILTER_MOVEABLE | COLLISION_FILTER_COLLIDABLE,
                    !COLLISION_GROUP_PHYSICS_TOY,
                )),
            ) {
                camera_collide_distance = distance.toi;
            }
        }
    }

    let mut degrees = arrow_axes * (2.0_f32.to_degrees() * time.delta_seconds());
    if control_state.is_dragging && drag_delta.is_finite() {
        // Like orbit.js, a full-window drag corresponds to one rotation.
        let size = Vec2::new(
            window.physical_width().max(1) as f32,
            window.physical_height().max(1) as f32,
        );
        let max_degrees = Vec2::splat(1000.0 * time.delta_seconds());
        degrees += (-360.0 * drag_delta / size).clamp(-max_degrees, max_degrees);
    }
    if degrees != Vec2::ZERO {
        let rotation = orbit_camera.rig.driver_mut::<YawPitch>();
        rotation.rotate_yaw_pitch(degrees.x, degrees.y);
        rotation.pitch_degrees = rotation.pitch_degrees.clamp(-89.9, 89.9);
    }
    let orbiting = control_state.is_dragging || arrow_axes != Vec2::ZERO;
    if degrees != Vec2::ZERO && !control_state.orbiting {
        player_audit::record(&mut audit, "camera.orbit");
    }
    control_state.orbiting = orbiting && (control_state.orbiting || degrees != Vec2::ZERO);

    if pointer_enabled && over_world && (can_grab || control_state.is_dragging) {
        let previous = orbit_camera.follow_distance;
        orbit_camera.follow_distance = (orbit_camera.follow_distance * zoom_scale(wheel_steps))
            .clamp(orbit_camera.min_distance, orbit_camera.max_distance);
        if orbit_camera.follow_distance != previous {
            let now = time.elapsed();
            if control_state
                .last_zoom
                .is_none_or(|last| now.saturating_sub(last) >= Duration::from_millis(250))
            {
                player_audit::record(&mut audit, "camera.zoom");
            }
            control_state.last_zoom = Some(now);
        }
    }

    let target_distance = orbit_camera.follow_distance;
    let arm_distance = orbit_camera.current_distance.exp_smooth_towards(
        &target_distance,
        ExpSmoothingParams {
            smoothness: 1.0,
            output_offset_scale: 1.0,
            delta_time_seconds: time.delta_seconds(),
        },
    );

    if arm_distance > camera_collide_distance {
        orbit_camera.current_distance.0 = Some(camera_collide_distance);
        orbit_camera.rig.driver_mut::<Arm>().offset.z = camera_collide_distance;
    } else {
        orbit_camera.rig.driver_mut::<Arm>().offset.z = arm_distance;
    }

    // Prevent camera roll
    let (_, _, roll) = camera_transform.rotation.to_euler(EulerRot::YXZ);

    // Update camera
    let calculated_transform = orbit_camera.rig.update(time.delta_seconds());
    let (yaw, pitch, _) = calculated_transform.rotation.to_euler(EulerRot::YXZ);

    camera_transform.translation = calculated_transform.position;
    camera_transform.rotation = Quat::from_euler(EulerRot::YXZ, yaw, pitch, roll);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rosebrowser_orbit_only_grabs_on_a_world_press_and_releases_when_blocked() {
        assert!(!orbit_dragging(false, true, true, false, true));
        assert!(!orbit_dragging(false, true, false, true, true));
        assert!(orbit_dragging(false, true, true, true, true));
        assert!(orbit_dragging(true, true, false, false, true));
        assert!(!orbit_dragging(true, true, false, false, false));
        assert!(!orbit_dragging(true, false, false, true, true));
    }

    #[test]
    fn rosebrowser_zoom_is_multiplicative_in_both_directions() {
        assert!(zoom_scale(1.0) < 1.0);
        assert!(zoom_scale(-1.0) > 1.0);
        assert!((zoom_scale(3.0) - zoom_scale(1.0).powi(3)).abs() < 1e-6);
    }
}

pub trait Interpolate {
    fn interpolate(self, other: Self, t: f32) -> Self;
}

impl Interpolate for f32 {
    fn interpolate(self, other: Self, t: f32) -> Self {
        self + ((other - self) * t)
    }
}

impl Interpolate for Vec3 {
    fn interpolate(self, other: Self, t: f32) -> Self {
        Vec3::lerp(self, other, t)
    }
}

impl Interpolate for Quat {
    fn interpolate(self, other: Self, t: f32) -> Self {
        // Technically should be a `slerp` for framerate independence, but the latter
        // will rotate in the negative direction when interpolating a 180..360 degree rotation
        // to the 0..180 range. See the comment about `yaw_degrees` in `YawPitch` for more details.
        Quat::lerp(self.normalize(), other.normalize(), t).normalize()
    }
}

pub struct ExpSmoothingParams {
    pub smoothness: f32,
    pub output_offset_scale: f32,
    pub delta_time_seconds: f32,
}

#[derive(Default, Debug)]
pub struct ExpSmoothed<T: Interpolate + Copy + std::fmt::Debug>(Option<T>);

impl<T: Interpolate + Copy + std::fmt::Debug> ExpSmoothed<T> {
    pub fn exp_smooth_towards(&mut self, other: &T, params: ExpSmoothingParams) -> T {
        // An ad-hoc multiplier to make default smoothness parameters
        // produce good-looking results.
        const SMOOTHNESS_MULT: f32 = 8.0;

        // Calculate the exponential blending based on frame time
        let interp_t = 1.0
            - (-SMOOTHNESS_MULT * params.delta_time_seconds / params.smoothness.max(1e-5)).exp();

        let prev = self.0.unwrap_or(*other);
        let smooth = prev.interpolate(*other, interp_t);

        self.0 = Some(smooth);

        #[allow(clippy::float_cmp)]
        if params.output_offset_scale != 1.0 {
            Interpolate::interpolate(*other, smooth, params.output_offset_scale)
        } else {
            smooth
        }
    }
}
