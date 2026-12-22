use crate::{
    components::{NameTagType, StaffBadge},
    render::WorldUiRect,
    rosebrowser_features::achievement_titles::EquippedTitleIds,
    systems::MAX_NAME_ROWS,
};
use arrayvec::ArrayVec;
use bevy::{
    prelude::{Color, Entity, Handle, Image, Resource, Vec2},
    utils::HashMap,
};
use std::{
    mem::{discriminant, Discriminant},
    sync::Arc,
};

pub struct NameTagData {
    pub image: Handle<Image>,
    pub size: Vec2,
    pub rects: ArrayVec<WorldUiRect, MAX_NAME_ROWS>,
}

pub struct NameTagPendingData {
    pub galley: Arc<egui::Galley>,
    pub colors: ArrayVec<Color, MAX_NAME_ROWS>,
    pub name_tag_type: NameTagType,
}

#[derive(Debug, PartialEq, Eq, Hash)]
pub struct NameTagKey {
    kind: Discriminant<NameTagType>,
    name: String,
    clan_name: Option<String>,
    staff_prefix: Option<&'static str>,
    titles: EquippedTitleIds,
}

#[derive(Default, Resource)]
pub struct NameTagCache {
    // The texture includes the name, clan text, badge prefix and titles, not the emblem.
    pub cache: HashMap<NameTagKey, NameTagData>,
    pub pending: HashMap<Entity, (NameTagKey, NameTagPendingData)>,
    pub pixels_per_point: f32,
    pub dispose: bool,
}

impl NameTagCache {
    pub(crate) fn key(
        kind: NameTagType,
        name: &str,
        clan_name: Option<&str>,
        badge: Option<StaffBadge>,
        titles: EquippedTitleIds,
    ) -> NameTagKey {
        NameTagKey {
            kind: discriminant(&kind),
            name: name.to_owned(),
            clan_name: clan_name.map(str::to_owned),
            staff_prefix: badge.map(StaffBadge::prefix),
            titles,
        }
    }

    pub(crate) fn take_pending(
        &mut self,
        entity: Entity,
        key: &NameTagKey,
    ) -> Option<NameTagPendingData> {
        self.pending
            .remove(&entity)
            .filter(|(pending_key, _)| pending_key == key)
            .map(|(_, data)| data)
    }
}

#[cfg(test)]
mod tests {
    use bevy::utils::HashSet;
    use rose_game_common::messages::server::StaffRole;

    use super::*;

    #[test]
    fn cache_separates_badges_even_when_names_or_display_text_match() {
        let keys: HashSet<_> = [
            ("Rose", None),
            ("Rose", Some(StaffBadge(StaffRole::Admin))),
            ("Rose", Some(StaffBadge(StaffRole::Support))),
            ("[ADMIN] Rose", None),
        ]
        .into_iter()
        .map(|(name, badge)| {
            NameTagCache::key(
                NameTagType::Character,
                name,
                Some("Clan"),
                badge,
                EquippedTitleIds::default(),
            )
        })
        .collect();
        assert_eq!(keys.len(), 4);
    }

    #[test]
    fn cache_separates_title_pairs_from_each_other_and_from_unequipped() {
        let keys: HashSet<_> = [(0, 0), (1, 0), (1, 2), (1, 3), (4, 0)]
            .into_iter()
            .map(|(primary, child)| {
                NameTagCache::key(
                    NameTagType::Character,
                    "Rose",
                    Some("Clan"),
                    None,
                    EquippedTitleIds { primary, child },
                )
            })
            .collect();
        assert_eq!(keys.len(), 5);
    }

    #[test]
    fn same_name_with_a_different_kind_does_not_share_a_layout() {
        let keys: HashSet<_> = [
            NameTagType::Character,
            NameTagType::Npc,
            NameTagType::Monster,
        ]
        .into_iter()
        .map(|kind| NameTagCache::key(kind, "Rose", None, None, EquippedTitleIds::default()))
        .collect();
        assert_eq!(keys.len(), 3);
    }
}
