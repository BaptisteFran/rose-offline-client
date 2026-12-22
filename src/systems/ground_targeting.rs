use std::f32::consts::TAU;

use bevy::{
    math::Vec3Swizzles,
    prelude::{Color, Entity, Gizmos, Vec2, Vec3},
};
use bevy_rapier3d::prelude::{CollisionGroups, QueryFilter, RapierContext};
use rose_data::SkillId;
use rose_game_common::components::SkillSlot;

use crate::components::{COLLISION_FILTER_MOVEABLE, COLLISION_GROUP_ZONE_TERRAIN};

const CM_PER_METRE: f32 = 100.0;
const SEGMENTS: usize = 48;
const MOVE_EPSILON: f32 = 0.05;
const PLATFORM_MIN_HEIGHT: f32 = 0.30;
const EDGE_OFFSET: f32 = 0.18;

#[derive(Default)]
pub(crate) struct GroundTargeting {
    player: Option<Entity>,
    arm_allowed: bool,
    frame_pick: Option<Vec3>,
    armed: Option<ArmedGroundTarget>,
}

struct ArmedGroundTarget {
    skill_slot: SkillSlot,
    skill_id: SkillId,
    radius: f32,
    point: Option<Vec3>, // Native Position, in cm.
    outline: Option<(Vec3, [Vec3; SEGMENTS + 1])>,
}

pub(crate) fn world_to_game(point: Vec3) -> Vec3 {
    Vec3::new(point.x, -point.z, point.y) * CM_PER_METRE
}

fn game_to_world(point: Vec3) -> Vec3 {
    Vec3::new(point.x, point.z, -point.y) / CM_PER_METRE
}

impl GroundTargeting {
    pub(crate) fn begin_frame(&mut self, player: Option<Entity>, block_arm: bool) {
        if player.is_none() || self.player != player {
            self.cancel();
        }
        self.player = player;
        self.arm_allowed = player.is_some() && !block_arm;
        self.frame_pick = None;
    }

    pub(crate) fn can_arm(&self, player: Entity) -> bool {
        self.arm_allowed && self.player == Some(player)
    }

    pub(crate) fn arm(
        &mut self,
        skill_slot: SkillSlot,
        skill_id: SkillId,
        scope_cm: u32,
        fallback: Vec3,
    ) {
        self.armed = Some(ArmedGroundTarget {
            skill_slot,
            skill_id,
            radius: (scope_cm as f32 / CM_PER_METRE).max(1.0),
            // As in the web client, start at the caster if the pointer has no pick.
            point: self
                .frame_pick
                .or_else(|| fallback.is_finite().then_some(fallback)),
            outline: None,
        });
    }

    pub(crate) fn is_active(&self) -> bool {
        self.armed.is_some()
    }

    pub(crate) fn track(&mut self, point: Vec3) {
        if point.is_finite() {
            self.frame_pick = Some(point);
            if let Some(armed) = self.armed.as_mut() {
                armed.point = Some(point);
            }
        }
    }

    pub(crate) fn cancel(&mut self) -> bool {
        self.armed.take().is_some()
    }

    pub(crate) fn confirm(&mut self) -> Option<(SkillSlot, SkillId, Vec2)> {
        let armed = self.armed.take()?;
        // A world click with no pick uses the last visible centre, as in groundtargeting.js.
        Some((armed.skill_slot, armed.skill_id, armed.point?.xy()))
    }

    pub(crate) fn draw(&mut self, rapier: &RapierContext, gizmos: &mut Gizmos) {
        let Some(armed) = self.armed.as_mut() else {
            return;
        };
        let Some(center) = armed.point.map(game_to_world) else {
            return;
        };
        if armed.outline.as_ref().is_some_and(|(old_center, _)| {
            (*old_center - center).abs().max_element() >= MOVE_EPSILON
        }) {
            armed.outline = None;
        }
        let (_, outline) = armed.outline.get_or_insert_with(|| {
            (
                center,
                sample_outline(center, armed.radius, |point| terrain_height(rapier, point)),
            )
        });
        gizmos.linestrip(outline.iter().copied(), Color::rgb_u8(0xa8, 0xdc, 0xff));
    }
}

fn terrain_height(rapier: &RapierContext, point: Vec3) -> Option<f32> {
    // Use only ground colliders, including dungeon floors, not props or actors.
    const PROBE_HALF_HEIGHT: f32 = 512.0;
    let origin = point + Vec3::Y * PROBE_HALF_HEIGHT;
    rapier
        .cast_ray(
            origin,
            -Vec3::Y,
            2.0 * PROBE_HALF_HEIGHT,
            false,
            QueryFilter::new().groups(CollisionGroups::new(
                COLLISION_FILTER_MOVEABLE,
                COLLISION_GROUP_ZONE_TERRAIN,
            )),
        )
        .map(|(_, distance)| origin.y - distance)
}

fn sample_outline(
    center: Vec3,
    radius: f32,
    mut height_at: impl FnMut(Vec3) -> Option<f32>,
) -> [Vec3; SEGMENTS + 1] {
    let flat = height_at(center).is_none_or(|ground| center.y > ground + PLATFORM_MIN_HEIGHT);
    let mut outline = std::array::from_fn(|i| {
        let (sin, cos) = (TAU * i as f32 / SEGMENTS as f32).sin_cos();
        let mut point = center + Vec3::new(cos * radius, 0.0, sin * radius);
        if !flat {
            point.y = height_at(point).unwrap_or(center.y);
        }
        point.y += EDGE_OFFSET;
        point
    });
    outline[SEGMENTS] = outline[0];
    outline
}

#[cfg(test)]
mod tests {
    use super::*;
    use rose_data_irose::IroseSkillPageType;

    const ACTIVE: usize = IroseSkillPageType::Active as usize;

    #[test]
    fn ground_targeting_uses_latest_ground_pick_or_caster_once() {
        let player = Entity::from_raw(1);
        let mut ground = GroundTargeting::default();
        let skill = SkillId::new(1091).unwrap();
        let slot = SkillSlot(ACTIVE, 3);
        let caster = Vec3::new(500.0, 1000.0, 320.0);
        ground.begin_frame(Some(player), false);
        ground.arm(slot, skill, 1200, caster);
        assert_eq!(ground.armed.as_ref().unwrap().radius, 12.0);
        let (_, _, point) = ground.confirm().unwrap();
        assert_eq!(point, caster.xy());
        assert!(ground.confirm().is_none());

        let picked = world_to_game(Vec3::new(16.0, -3.0, -25.0));
        assert_eq!(picked, Vec3::new(1600.0, 2500.0, -300.0));
        ground.track(picked);
        ground.arm(slot, skill, 0, caster);
        assert_eq!(ground.armed.as_ref().unwrap().radius, 1.0);
        ground.begin_frame(Some(player), false);
        ground.track(Vec3::splat(f32::NAN));
        let (confirmed, id, point) = ground.confirm().unwrap();
        assert_eq!((confirmed.0, confirmed.1, id), (slot.0, slot.1, skill));
        assert_eq!(point, picked.xy());
    }

    #[test]
    fn ground_targeting_clears_on_session_change_and_cancel() {
        let mut ground = GroundTargeting::default();
        let player = Entity::from_raw(1);
        ground.begin_frame(Some(player), false);
        assert!(ground.can_arm(player));
        let slot = SkillSlot(ACTIVE, 0);
        let skill = SkillId::new(1091).unwrap();
        ground.arm(slot, skill, 1200, Vec3::ZERO);
        ground.begin_frame(None, false);
        assert!(!ground.can_arm(player));
        assert!(ground.confirm().is_none());

        ground.begin_frame(Some(player), false);
        ground.arm(slot, skill, 1200, Vec3::ZERO);
        ground.begin_frame(Some(player), true);
        assert!(!ground.can_arm(player));
        assert!(ground.cancel());
        assert!(!ground.is_active());
    }

    #[test]
    fn ground_targeting_outline_follows_slopes_but_lies_flat_on_platforms() {
        let terrain = |p: Vec3| Some(p.x * 0.1 - 2.0);
        let center = Vec3::new(20.0, 0.1, -30.0);
        let outline = sample_outline(center, 12.0, terrain);
        assert_eq!(outline[0], outline[SEGMENTS]);
        for p in outline {
            assert!((Vec2::new(p.x - center.x, p.z - center.z).length() - 12.0).abs() < 1e-4);
            assert!((p.y - terrain(p).unwrap() - EDGE_OFFSET).abs() < 1e-4);
        }
        let platform = center + Vec3::Y;
        assert!(sample_outline(platform, 12.0, terrain)
            .iter()
            .all(|point| point.y == platform.y + EDGE_OFFSET));
    }
}
