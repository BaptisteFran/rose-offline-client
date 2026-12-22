use bevy::prelude::Component;
use rose_game_common::messages::server::StaffRole;

/// Authenticated display metadata, not a gameplay or admin capability.
#[derive(Component, Clone, Copy, Debug, PartialEq, Eq)]
pub struct StaffBadge(pub StaffRole);

impl StaffBadge {
    pub const fn prefix(self) -> &'static str {
        match self.0 {
            StaffRole::Admin => "[ADMIN] ",
            StaffRole::Support => "[SUPPORT] ",
        }
    }

    pub const fn rgb(self) -> [u8; 3] {
        match self.0 {
            StaffRole::Admin => [0xc5, 0x9b, 0xff],
            StaffRole::Support => [0x6b, 0xe6, 0xb2],
        }
    }
}
