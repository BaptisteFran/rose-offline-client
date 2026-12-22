use bevy::prelude::Resource;
use rose_game_common::messages::server::StaffRole;

use crate::components::StaffBadge;

#[derive(Resource)]
pub struct Account {
    pub username: String,
    pub password: String,
    pub is_admin: bool,
    pub is_support: bool,
}

impl Account {
    pub(crate) fn staff_badge(&self) -> Option<StaffBadge> {
        if self.is_admin {
            Some(StaffBadge(StaffRole::Admin))
        } else if self.is_support {
            Some(StaffBadge(StaffRole::Support))
        } else {
            None
        }
    }
}
