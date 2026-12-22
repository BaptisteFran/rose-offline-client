use std::time::{Duration, Instant};

use bevy::prelude::Component;

const LIFETIME: Duration = Duration::from_millis(4500);
const MAX_CHARS: usize = 150;

#[derive(Component)]
pub(crate) struct ChatBubble {
    pub(crate) text: String,
    expires_at: Instant,
}

impl ChatBubble {
    pub(crate) fn new(text: &str, now: Instant) -> Option<Self> {
        let text = text.trim();
        if text.is_empty() || text.starts_with('/') {
            return None;
        }
        let mut chars = text.chars();
        let mut text: String = chars.by_ref().take(MAX_CHARS).collect();
        if chars.next().is_some() {
            text.push('…');
        }
        Some(Self {
            text,
            expires_at: now + LIFETIME,
        })
    }

    pub(crate) fn is_expired(&self, now: Instant) -> bool {
        now >= self.expires_at
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bubbles_expire_and_ignore_empty_or_command_messages() {
        let now = Instant::now();
        assert!(ChatBubble::new("  ", now).is_none());
        assert!(ChatBubble::new("/noexp", now).is_none());
        let text = "é".repeat(MAX_CHARS + 1);
        let bubble = ChatBubble::new(&text, now).unwrap();
        assert_eq!(bubble.text, format!("{}…", "é".repeat(MAX_CHARS)));
        assert!(!bubble.is_expired(now + LIFETIME - Duration::from_millis(1)));
        assert!(bubble.is_expired(now + LIFETIME));
    }
}
