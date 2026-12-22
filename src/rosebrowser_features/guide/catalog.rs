use std::{collections::HashSet, sync::OnceLock};

#[cfg(feature = "packed-assets")]
use anyhow::Context;
#[cfg(feature = "packed-assets")]
use rose_file_readers::VirtualFilesystem;
use serde::{de, Deserialize};

#[cfg(feature = "packed-assets")]
const LESSONS_PATH: &str = "rosebrowser_features/guide/lessons.en.json";
#[cfg(feature = "packed-assets")]
static PACKED_LESSONS: OnceLock<Vec<Lesson>> = OnceLock::new();

// These are the web signal names, not an interface for dispatching game actions.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(super) enum Panel {
    Character,
    Inventory,
    QuestList,
    SkillList,
    SkillTree,
    Pet,
    Minimap,
    FriendList,
    Clan,
    ItemMall,
    Settings,
    EventCalendar,
    DailyRoulette,
    DungeonFinder,
    CharacterPreview,
    #[serde(rename = "npcchat")]
    NpcChat,
    #[serde(rename = "npcstore")]
    NpcStore,
    Bank,
    Craft,
    #[serde(rename = "craftshop")]
    CraftShop,
    Refine,
    Disassemble,
    #[serde(rename = "inscribescroll")]
    InscribeScroll,
    Trade,
    #[serde(rename = "personalstore")]
    PersonalStore,
    #[serde(rename = "personalstoreSetup")]
    PersonalStoreSetup,
    Revive,
}

impl Panel {
    fn is_web_shortcut(self) -> bool {
        matches!(
            self,
            Self::Character
                | Self::Inventory
                | Self::QuestList
                | Self::SkillList
                | Self::SkillTree
                | Self::Pet
                | Self::Minimap
                | Self::FriendList
                | Self::Clan
                | Self::ItemMall
                | Self::Settings
                | Self::EventCalendar
                | Self::DailyRoulette
                | Self::DungeonFinder
                | Self::CharacterPreview
        )
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq)]
pub(super) enum Condition {
    #[serde(rename = "world.joined")]
    WorldJoined,
    #[serde(rename = "world.moved")]
    WorldMoved,
    #[serde(rename = "combat.target")]
    CombatTarget,
    #[serde(rename = "combat.engaged")]
    CombatEngaged,
    #[serde(rename = "quest.active")]
    QuestActive,
    #[serde(rename = "quest.tracked")]
    QuestTracked,
    #[serde(rename = "stats.available")]
    StatsAvailable,
    #[serde(rename = "hotbar.assigned")]
    HotbarAssigned,
    #[serde(rename = "job.hasClass")]
    HasClass,
    #[serde(rename = "job.firstAvailable")]
    FirstJobAvailable,
    #[serde(rename = "fairy.blessed")]
    FairyBlessed,
    #[serde(rename = "party.joined")]
    PartyJoined,
    #[serde(rename = "clan.joined")]
    ClanJoined,
    #[serde(rename = "pet.owned")]
    PetOwned,
    #[serde(rename = "mount.equipped")]
    MountEquipped,
    #[serde(rename = "dungeon.eligible")]
    DungeonEligible,
    #[serde(rename = "roulette.available")]
    RouletteAvailable,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(super) enum Signal {
    Open(Panel),
    State(Condition),
}

impl<'de> Deserialize<'de> for Signal {
    fn deserialize<D: de::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        use de::IntoDeserializer;
        let signal = String::deserialize(deserializer)?;
        if let Some(panel) = signal.strip_prefix("open:") {
            Panel::deserialize(panel.into_deserializer()).map(Self::Open)
        } else {
            Condition::deserialize(signal.as_str().into_deserializer()).map(Self::State)
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Step {
    pub text: String,
    pub panel: Option<Panel>,
    goal: Option<Signal>,
}

impl Step {
    pub fn goal(&self) -> Option<Signal> {
        self.goal.or_else(|| self.panel.map(Signal::Open))
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Lesson {
    pub id: String,
    pub title: String,
    pub category: String,
    pub prompt: Option<Signal>,
    pub min_level: Option<u32>,
    pub max_level: Option<u32>,
    pub steps: Vec<Step>,
}

impl Lesson {
    pub fn matches(&self, query: &str) -> bool {
        query.is_empty()
            || [&self.title, &self.category]
                .into_iter()
                .chain(self.steps.iter().map(|step| &step.text))
                .any(|text| text.to_lowercase().contains(query))
    }

    pub fn web_only(&self) -> bool {
        self.id == "second-character"
    }
}

fn parse_catalog(source: &[u8]) -> anyhow::Result<Vec<Lesson>> {
    let lessons: Vec<Lesson> = serde_json::from_slice(source)?;
    let mut ids = HashSet::new();
    for lesson in &lessons {
        anyhow::ensure!(
            !lesson.id.is_empty()
                && ids.insert(&lesson.id)
                && !lesson.title.trim().is_empty()
                && !lesson.category.trim().is_empty()
                && !lesson.steps.is_empty()
                && lesson.steps.iter().all(|step| {
                    !step.text.trim().is_empty() && step.panel.is_none_or(Panel::is_web_shortcut)
                }),
            "Invalid or duplicate Fairy Tutorials lesson: {}",
            lesson.id
        );
    }
    Ok(lessons)
}

#[cfg(feature = "packed-assets")]
pub(crate) fn init_packed_assets(vfs: &VirtualFilesystem) -> anyhow::Result<()> {
    let bytes = crate::asset_source::read_native_asset(vfs, LESSONS_PATH)?;
    let loaded = parse_catalog(&bytes).with_context(|| format!("parsing {LESSONS_PATH}"))?;
    // Live sessions keep lesson indices, so never replace an initialized catalog.
    let _ = PACKED_LESSONS.set(loaded);
    Ok(())
}

pub(super) fn lessons() -> &'static [Lesson] {
    #[cfg(feature = "packed-assets")]
    if let Some(lessons) = PACKED_LESSONS.get() {
        return lessons;
    }

    #[cfg(any(not(feature = "packed-assets"), test))]
    {
        static EMBEDDED_LESSONS: OnceLock<Vec<Lesson>> = OnceLock::new();
        EMBEDDED_LESSONS.get_or_init(|| {
            parse_catalog(include_bytes!("lessons.en.json")).unwrap_or_else(|error| {
                log::error!("Could not load Fairy Tutorials: {error:#}");
                Vec::new()
            })
        })
    }

    #[cfg(all(feature = "packed-assets", not(test)))]
    {
        &[]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_retains_web_order_levels_and_explicit_goal_precedence() {
        let lessons = lessons();
        assert_eq!(lessons.len(), 46);
        assert_eq!(
            lessons
                .iter()
                .map(|lesson| lesson.steps.len())
                .sum::<usize>(),
            147
        );
        assert_eq!(lessons[0].id, "first-steps");
        assert_eq!(lessons[0].max_level, Some(5));
        assert_eq!(lessons[13].id, "npc-shops");
        assert_eq!(lessons[28].id, "chat-channels");
        assert!(lessons.last().unwrap().web_only());
        let quest = lessons.iter().find(|l| l.id == "track-a-quest").unwrap();
        assert_eq!(quest.steps[0].goal(), Some(Signal::Open(Panel::QuestList)));
        assert_eq!(
            quest.steps[1].goal(),
            Some(Signal::State(Condition::QuestTracked))
        );
        assert!(quest.matches("checkbox beside its name"));
        assert!(!quest.matches("empty socket"));
    }

    #[cfg(feature = "packed-assets")]
    #[test]
    fn packed_lessons_require_the_native_entry_and_validate_its_contents() {
        use crate::rosebrowser_features::test_pack;

        const ENTRY: &str = "ROSEPORTAL/NATIVE/rosebrowser_features/guide/lessons.en.json";
        let missing = test_pack::vfs(&[]);
        assert!(init_packed_assets(&missing).is_err());
        let invalid = test_pack::vfs(&[(ENTRY, br#"[{"id":"missing-fields"}]"#)]);
        assert!(init_packed_assets(&invalid).is_err());

        let valid = test_pack::vfs(&[(ENTRY, include_bytes!("lessons.en.json"))]);
        init_packed_assets(&valid).unwrap();
        assert_eq!(PACKED_LESSONS.get().unwrap()[0].id, "first-steps");
    }

    #[test]
    fn rejects_action_fields_and_non_allowlisted_panel_names() {
        for extra in [
            r#""panel":"buy""#,
            r#""panel":"npcstore""#,
            r#""goal":"open:__proto__""#,
            r#""action":"/noexp""#,
        ] {
            let json = format!(
                r#"[{{"id":"a","title":"A","category":"A","steps":[{{"text":"hello",{extra}}}]}}]"#
            );
            assert!(parse_catalog(json.as_bytes()).is_err(), "{extra}");
        }
    }
}
