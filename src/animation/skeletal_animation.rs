use std::f32::consts::FRAC_PI_2;

use bevy::{
    asset::LoadState,
    prelude::{
        AssetServer, Assets, Component, Deref, DerefMut, Entity, EventWriter, Handle, Parent,
        Query, Res, Transform, Without,
    },
    reflect::Reflect,
    render::mesh::skinning::SkinnedMesh,
    time::Time,
};

use crate::{
    animation::{AnimationFrameEvent, AnimationState, ZmoAsset},
    components::CharacterModel,
    resources::GameData,
};
use rose_data::CharacterMotionAction;

#[derive(Component)]
pub(crate) struct AnimatedAccessory {
    pub avatar_root: Entity,
    pub motions: [Handle<ZmoAsset>; 3],
}

// Animation indices on the wearer depend on the equipped weapon. Compare the
// resolved clips so a weapon change immediately selects the correct gait.
pub(super) fn sync_accessory_motion(
    parents: Query<&Parent>,
    wearers: Query<(&CharacterModel, &SkeletalAnimation), Without<AnimatedAccessory>>,
    mut accessories: Query<(&AnimatedAccessory, &mut SkeletalAnimation)>,
) {
    for (accessory, mut active) in &mut accessories {
        let wearer = parents
            .get(accessory.avatar_root)
            .ok()
            .and_then(|parent| wearers.get(parent.get()).ok());
        let (index, speed) = match wearer {
            Some((model, motion))
                if motion.motion() == &model.action_motions[CharacterMotionAction::Walk] =>
            {
                (1, motion.animation_speed())
            }
            Some((model, motion))
                if motion.motion() == &model.action_motions[CharacterMotionAction::Run] =>
            {
                (2, motion.animation_speed())
            }
            _ => (0, 1.0),
        };
        let clip = &accessory.motions[index];
        if active.motion() != clip {
            *active = SkeletalAnimation::repeat(clip.clone(), None);
        }
        active.set_animation_speed(speed);
    }
}

#[derive(Component, Reflect, Deref, DerefMut)]
pub struct SkeletalAnimation(AnimationState);

impl SkeletalAnimation {
    pub fn repeat(motion: Handle<ZmoAsset>, limit: Option<usize>) -> Self {
        Self(AnimationState::repeat(motion, limit))
    }

    pub fn once(motion: Handle<ZmoAsset>) -> Self {
        Self(AnimationState::once(motion))
    }

    pub fn with_animation_speed(mut self, animation_speed: f32) -> Self {
        self.0.set_animation_speed(animation_speed);
        self
    }
}

pub fn skeletal_animation_system(
    mut query_animations: Query<(
        Entity,
        &mut SkeletalAnimation,
        Option<&SkinnedMesh>,
        Option<&AnimatedAccessory>,
    )>,
    mut query_transform: Query<&mut Transform>,
    mut animation_frame_events: EventWriter<AnimationFrameEvent>,
    motion_assets: Res<Assets<ZmoAsset>>,
    asset_server: Res<AssetServer>,
    game_data: Res<GameData>,
    time: Res<Time>,
) {
    for (entity, mut skeletal_animation, skinned_mesh, accessory) in query_animations.iter_mut() {
        if skeletal_animation.completed() {
            continue;
        }

        let zmo_handle = skeletal_animation.motion();
        let zmo_asset = if let Some(zmo_asset) = motion_assets.get(zmo_handle) {
            zmo_asset
        } else {
            if matches!(
                asset_server.get_load_state(zmo_handle),
                LoadState::Failed | LoadState::Unloaded
            ) {
                // If the asset has failed to load, mark the animation as completed
                skeletal_animation.set_completed();
            }

            continue;
        };

        let animation = &mut skeletal_animation.0;
        animation.advance(zmo_asset, &time);

        if accessory.is_none() {
            animation.iter_animation_events(zmo_asset, |event_id| {
                if let Some(flags) = game_data.animation_event_flags.get(event_id as usize) {
                    if !flags.is_empty() {
                        animation_frame_events.send(AnimationFrameEvent::new(entity, *flags));
                    }
                }
            });
        }

        let Some(skinned_mesh) = skinned_mesh else {
            continue;
        };
        let current_frame_fract = animation.current_frame_fract();
        let current_frame_index = animation.current_frame_index();
        let next_frame_index = animation.next_frame_index();
        let interpolate_weight = animation
            .interpolate_weight()
            .map(|w| (w * FRAC_PI_2).sin());

        for (bone_id, bone_entity) in skinned_mesh.joints.iter().enumerate() {
            let Ok(mut bone_transform) = query_transform.get_mut(*bone_entity) else {
                continue;
            };

            if let Some(translation) = zmo_asset.sample_translation(
                bone_id,
                current_frame_fract,
                current_frame_index,
                next_frame_index,
            ) {
                if let Some(blend_weight) = interpolate_weight {
                    bone_transform.translation =
                        bone_transform.translation.lerp(translation, blend_weight);
                } else {
                    bone_transform.translation = translation;
                }
            }

            if let Some(rotation) = zmo_asset.sample_rotation(
                bone_id,
                current_frame_fract,
                current_frame_index,
                next_frame_index,
            ) {
                if let Some(blend_weight) = interpolate_weight {
                    bone_transform.rotation = bone_transform.rotation.slerp(rotation, blend_weight);
                } else {
                    bone_transform.rotation = rotation;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::{
        asset::HandleId,
        prelude::{App, BuildWorldChildren, Update},
    };
    use rose_game_common::components::CharacterGender;

    #[test]
    fn equipped_accessory_tracks_movement_but_idles_during_other_actions() {
        let mut app = App::new();
        app.add_systems(Update, sync_accessory_motion);
        let clip = || Handle::weak(HandleId::random::<ZmoAsset>());
        let mut model = CharacterModel {
            gender: CharacterGender::Male,
            action_motions: Default::default(),
            model_parts: Default::default(),
        };
        let walk = clip();
        let run = clip();
        model.action_motions[CharacterMotionAction::Walk] = walk.clone();
        model.action_motions[CharacterMotionAction::Run] = run.clone();
        let actor = app.world.spawn(model).id();
        let avatar_root = app.world.spawn_empty().id();
        app.world.entity_mut(actor).add_child(avatar_root);
        let motions = [clip(), clip(), clip()];
        let accessory = app
            .world
            .spawn((
                AnimatedAccessory {
                    avatar_root,
                    motions: motions.clone(),
                },
                SkeletalAnimation::repeat(motions[0].clone(), None),
            ))
            .id();
        for (action, slot, speed) in [(walk, 1, 1.25), (run, 2, 1.5), (clip(), 0, 1.0)] {
            app.world.entity_mut(actor).insert(
                SkeletalAnimation::repeat(action, None).with_animation_speed(if slot == 0 {
                    2.0
                } else {
                    speed
                }),
            );
            app.update();
            let active = app.world.get::<SkeletalAnimation>(accessory).unwrap();
            assert_eq!(active.motion(), &motions[slot]);
            assert_eq!(active.animation_speed(), speed);
        }
    }
}
