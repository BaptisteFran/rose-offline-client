use bevy::prelude::Event;
use rose_game_common::messages::server::StaffRole;

#[derive(Event)]
pub enum ChatboxEvent {
    Say(String, String, Option<StaffRole>),
    Shout(String, String),
    Whisper(String, String),
    Announce(Option<String>, String),
    System(String),
    Quest(String),
}

impl ChatboxEvent {
    pub(crate) fn from_server_announcement(name: Option<String>, text: String) -> Self {
        // The daily calendar puts this tag on its senderless notices. Named
        // announcements (including GM messages) continue to use the banner.
        if name.is_none() && text.starts_with("[Event] ") {
            Self::System(text)
        } else {
            Self::Announce(name, text)
        }
    }
}
