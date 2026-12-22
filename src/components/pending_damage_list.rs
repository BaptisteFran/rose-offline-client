use bevy::prelude::{Component, Deref, DerefMut, Entity};

use rose_data::SkillId;
use rose_game_common::data::Damage;

pub struct PendingDamage {
    pub age: f32,
    pub attacker: Option<Entity>,
    pub damage: Damage,
    pub is_kill: bool,
    pub is_immediate: bool,
    pub from_skill: Option<(SkillId, i32)>,
    pub final_swing_queued: bool,
}

/// Network removal may precede the contact frame. Retain the model, not its network ID.
#[derive(Component)]
pub struct DetachedWeaponTarget;

impl PendingDamage {
    pub fn new(
        attacker: Option<Entity>,
        damage: Damage,
        is_kill: bool,
        is_immediate: bool,
        from_skill: Option<(SkillId, i32)>,
    ) -> Self {
        Self {
            age: 0.0,
            attacker,
            damage,
            is_kill,
            is_immediate,
            from_skill,
            final_swing_queued: false,
        }
    }

    pub fn is_delayed_weapon_kill(&self) -> bool {
        self.is_kill && !self.is_immediate && self.from_skill.is_none() && self.attacker.is_some()
    }
}

#[derive(Component, Deref, DerefMut)]
pub struct PendingDamageList {
    pub pending_damage: Vec<PendingDamage>,
}

impl PendingDamageList {
    pub fn has_fatal_damage(&self) -> bool {
        self.iter().any(|damage| damage.is_kill)
    }
}

impl Default for PendingDamageList {
    fn default() -> Self {
        Self {
            pending_damage: Vec::with_capacity(32),
        }
    }
}
