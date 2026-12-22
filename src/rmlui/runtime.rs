use std::{
    borrow::Cow,
    collections::{BTreeMap, HashMap, HashSet},
    fmt::Write,
};

use anyhow::{ensure, Context as _, Result};
use bevy::{
    prelude::{
        App, IntoSystemConfigs, NonSendMut, OnEnter, OnExit, Query, Res, ResMut, State, Update,
        With, World,
    },
    window::{CursorGrabMode, PrimaryWindow, Window},
};
use bevy_egui::{egui, EguiContexts};
#[cfg(feature = "packed-assets")]
use rose_file_readers::VirtualFilesystem;
use rose_rmlui::{
    Context, DocumentId, FontOptions, Frame, Hit, PointerInput, TextureData, TextureId,
};

use super::{with_hit_ui, ControlState, Field, Fields, Panel, RmlUiPort, SlotVisual};
#[cfg(feature = "packed-assets")]
use crate::{asset_source::read_native_asset, resources::VfsResource};
use crate::{
    resources::{AppState, UiResources, UiSprite, UiTexture, UiTheme},
    ui::{native_ui_blocks_rml_pointer, ui_exit_system, UiStateDragAndDrop, UiStateWindows},
    Config, UiSystemSets,
};

#[derive(Clone, Copy)]
struct Asset {
    path: &'static str,
    #[cfg(any(not(feature = "packed-assets"), test))]
    embedded: &'static [u8],
}

type AssetBytes = Cow<'static, [u8]>;
type ReadAsset<'a> = dyn Fn(Asset) -> Result<AssetBytes> + 'a;

impl Asset {
    #[cfg(any(not(feature = "packed-assets"), test))]
    fn read_embedded(self) -> Result<AssetBytes> {
        Ok(Cow::Borrowed(self.embedded))
    }

    #[cfg(feature = "packed-assets")]
    fn read_packed(self, vfs: &VirtualFilesystem) -> Result<AssetBytes> {
        read_native_asset(vfs, self.path)
            .map(Cow::Owned)
            .with_context(|| format!("read RmlUi asset {}", self.path))
    }

    fn read_text(self, read: &ReadAsset<'_>) -> Result<Cow<'static, str>> {
        let invalid_utf8 = || format!("invalid UTF-8 in RmlUi asset {}", self.path);
        let text = match read(self)? {
            Cow::Borrowed(bytes) => {
                Cow::Borrowed(std::str::from_utf8(bytes).with_context(invalid_utf8)?)
            }
            Cow::Owned(bytes) => Cow::Owned(String::from_utf8(bytes).with_context(invalid_utf8)?),
        };
        ensure!(
            !text.trim().is_empty() && !text.contains('\0'),
            "empty text or embedded NUL in RmlUi asset {}",
            self.path
        );
        Ok(text)
    }
}

macro_rules! document_asset {
    ($file:expr) => {
        Asset {
            path: concat!("rmlui/documents/", $file),
            #[cfg(any(not(feature = "packed-assets"), test))]
            embedded: include_bytes!(concat!("documents/", $file)),
        }
    };
}

const BUNDLED_FONT: Asset = Asset {
    path: "fonts/Ubuntu-M.ttf",
    #[cfg(any(not(feature = "packed-assets"), test))]
    embedded: include_bytes!("../fonts/Ubuntu-M.ttf"),
};
const CLASSIC_STYLE: Asset = document_asset!("classic.rcss");
const PROGRESSION_STYLE: Asset = document_asset!("progression.rcss");
const ARTISAN_STYLES: &[Asset] = &[PROGRESSION_STYLE, document_asset!("artisan.rcss")];
const HUD_CLASSIC_STYLE: Asset = document_asset!("hud_classic.rcss");
const MENU_ATLAS: &str = "?rose-menu-atlas";
const HUD_FLOURISH: &str = "?rose-hud-flourish";
const MINIMAP_ATLAS: &str = "?rose-minimap-atlas";
const ROULETTE_ATLAS: &str = "?rose-roulette-atlas";
const MESSAGE_BOX_MARKER: &str = "?rose-message-box-layer";
const CHROME_ATLASES: &[(&str, [u32; 2], Asset)] = &[
    (
        MENU_ATLAS,
        [320, 256],
        document_asset!("hud_menu_atlas.tga"),
    ),
    (HUD_FLOURISH, [56, 34], document_asset!("hud_flourish.tga")),
    (
        MINIMAP_ATLAS,
        [96, 64],
        document_asset!("minimap_atlas.tga"),
    ),
    (
        ROULETTE_ATLAS,
        [192, 128],
        document_asset!("roulette_atlas.tga"),
    ),
];
const GAME_DOCUMENTS: &[Kind] = &[
    Kind::Hud,
    Kind::Quickbars,
    Kind::Minimap,
    Kind::Chat,
    Kind::Inventory,
    Kind::CharacterInfo,
    Kind::AchievementTitles,
    Kind::Skills,
    Kind::SkillTree,
    Kind::Quests,
    Kind::Pets,
    Kind::EventCalendar,
    Kind::Roulette,
    Kind::DungeonFinder,
    Kind::DungeonLeaderboard,
    Kind::CharacterPreview,
    Kind::Clan,
    Kind::Friends,
    Kind::ItemMall,
    Kind::PersonalStore,
    Kind::PersonalStoreSetup,
    Kind::Craft,
    Kind::CraftShopSetup,
    Kind::InscribeScroll,
    Kind::Disassemble,
    Kind::NpcStore,
    Kind::Bank,
    Kind::Conversation,
    Kind::Help,
    Kind::AdminPanel,
    Kind::AruaGuide,
    Kind::AruaCatalog,
    Kind::Respawn,
    Kind::Menu,
    Kind::Settings,
    Kind::SystemMenu,
    Kind::MessageBox,
];
const STACKED_POPUPS: [Kind; 25] = [
    Kind::CharacterInfo,
    Kind::AchievementTitles,
    Kind::Skills,
    Kind::SkillTree,
    Kind::Quests,
    Kind::Pets,
    Kind::EventCalendar,
    Kind::Roulette,
    Kind::DungeonFinder,
    Kind::DungeonLeaderboard,
    Kind::CharacterPreview,
    Kind::Clan,
    Kind::Friends,
    Kind::ItemMall,
    Kind::PersonalStore,
    Kind::PersonalStoreSetup,
    Kind::Craft,
    Kind::CraftShopSetup,
    Kind::InscribeScroll,
    Kind::Disassemble,
    Kind::NpcStore,
    Kind::Bank,
    Kind::Conversation,
    Kind::Help,
    Kind::AdminPanel,
];
const LOGIN_DOCUMENTS: &[Kind] = &[Kind::Login, Kind::ServerSelect];
const CHARACTER_DOCUMENTS: &[Kind] = &[Kind::Characters];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Hud,
    Quickbars,
    Minimap,
    Chat,
    Inventory,
    CharacterInfo,
    AchievementTitles,
    Skills,
    SkillTree,
    Quests,
    Pets,
    EventCalendar,
    Roulette,
    DungeonFinder,
    DungeonLeaderboard,
    CharacterPreview,
    Clan,
    Friends,
    ItemMall,
    PersonalStore,
    PersonalStoreSetup,
    Craft,
    CraftShopSetup,
    InscribeScroll,
    Disassemble,
    NpcStore,
    Bank,
    Conversation,
    Help,
    AdminPanel,
    AruaGuide,
    AruaCatalog,
    Respawn,
    Menu,
    Settings,
    SystemMenu,
    MessageBox,
    Login,
    ServerSelect,
    Characters,
}

impl Kind {
    fn panel(self, port: &mut RmlUiPort) -> &mut Panel {
        match self {
            Self::Hud => &mut port.hud,
            Self::Quickbars => &mut port.quickbars,
            Self::Minimap => &mut port.minimap,
            Self::Chat => &mut port.chat,
            Self::Inventory => &mut port.inventory,
            Self::CharacterInfo => &mut port.character_info,
            Self::AchievementTitles => &mut port.achievement_titles,
            Self::Skills => &mut port.skills,
            Self::SkillTree => &mut port.skill_tree,
            Self::Quests => &mut port.quest_list,
            Self::Pets => &mut port.pets,
            Self::EventCalendar => &mut port.event_calendar,
            Self::Roulette => &mut port.roulette,
            Self::DungeonFinder => &mut port.dungeon_finder,
            Self::DungeonLeaderboard => &mut port.dungeon_leaderboard,
            Self::CharacterPreview => &mut port.character_preview,
            Self::Clan => &mut port.clan,
            Self::Friends => &mut port.friends,
            Self::ItemMall => &mut port.item_mall,
            Self::PersonalStore => &mut port.personal_store,
            Self::PersonalStoreSetup => &mut port.personal_store_setup,
            Self::Craft => &mut port.craft,
            Self::CraftShopSetup => &mut port.craft_shop_setup,
            Self::InscribeScroll => &mut port.inscribe_scroll,
            Self::Disassemble => &mut port.disassemble,
            Self::NpcStore => &mut port.npc_store,
            Self::Bank => &mut port.bank,
            Self::Conversation => &mut port.conversation,
            Self::Help => &mut port.help,
            Self::AdminPanel => &mut port.admin_panel,
            Self::AruaGuide => &mut port.arua_guide,
            Self::AruaCatalog => &mut port.arua_catalog,
            Self::Respawn => &mut port.respawn,
            Self::Menu => &mut port.menu,
            Self::Settings => &mut port.settings,
            Self::SystemMenu => &mut port.system_menu,
            Self::MessageBox => &mut port.message_box,
            Self::Login => &mut port.login,
            Self::ServerSelect => &mut port.server_select,
            Self::Characters => &mut port.characters,
        }
    }

    fn template(self) -> (&'static str, Asset, &'static [Asset]) {
        macro_rules! document {
            ($name:literal, shared: $styles:expr) => {
                ($name, document_asset!(concat!($name, ".rml")), $styles)
            };
            ($name:literal $(, before: $before:expr)? $(, after: $after:expr)?) => {
                (
                    $name,
                    document_asset!(concat!($name, ".rml")),
                    &[
                        $($before,)?
                        document_asset!(concat!($name, ".rcss")),
                        $($after,)?
                    ],
                )
            };
        }
        match self {
            Self::Hud => document!("hud", after: HUD_CLASSIC_STYLE),
            Self::Quickbars => document!("quickbars"),
            Self::Minimap => document!("minimap"),
            Self::Chat => document!("chat"),
            Self::Inventory => document!("inventory"),
            Self::CharacterInfo => document!("character", before: PROGRESSION_STYLE),
            Self::AchievementTitles => document!("achievement_titles", before: PROGRESSION_STYLE),
            Self::Skills => document!("skills", before: PROGRESSION_STYLE),
            Self::SkillTree => document!("skill_tree", before: PROGRESSION_STYLE),
            Self::Quests => document!("quests", before: PROGRESSION_STYLE),
            Self::Pets => document!("pets", before: PROGRESSION_STYLE),
            Self::EventCalendar => document!("event_calendar", before: PROGRESSION_STYLE),
            Self::Roulette => document!("roulette", before: PROGRESSION_STYLE),
            Self::DungeonFinder => document!("dungeon_finder", before: PROGRESSION_STYLE),
            Self::DungeonLeaderboard => document!("dungeon_leaderboard", before: PROGRESSION_STYLE),
            Self::CharacterPreview => document!("character_preview", before: PROGRESSION_STYLE),
            Self::Clan => document!("clan", before: PROGRESSION_STYLE),
            Self::Friends => document!("friends", before: PROGRESSION_STYLE),
            Self::ItemMall => document!("item_mall", before: PROGRESSION_STYLE),
            Self::PersonalStore => document!("personal_store", before: PROGRESSION_STYLE),
            Self::PersonalStoreSetup => {
                document!("personal_store_setup", before: PROGRESSION_STYLE)
            }
            Self::Craft => document!("craft", shared: ARTISAN_STYLES),
            Self::CraftShopSetup => document!("craft_shop_setup", shared: ARTISAN_STYLES),
            Self::InscribeScroll => document!("inscribe_scroll", shared: ARTISAN_STYLES),
            Self::Disassemble => document!("disassemble", shared: ARTISAN_STYLES),
            Self::NpcStore => document!("npc_store", before: PROGRESSION_STYLE),
            Self::Bank => document!("bank", before: PROGRESSION_STYLE),
            Self::Conversation => document!("npc_chat", before: PROGRESSION_STYLE),
            Self::Help => document!("help", before: PROGRESSION_STYLE),
            Self::AdminPanel => document!("admin_panel", before: PROGRESSION_STYLE),
            Self::AruaGuide => document!("arua_guide", before: PROGRESSION_STYLE),
            Self::AruaCatalog => document!("arua_catalog", before: PROGRESSION_STYLE),
            Self::Respawn => document!("respawn", before: PROGRESSION_STYLE),
            Self::Menu => document!("hud_menu"),
            Self::Settings => document!("settings"),
            Self::SystemMenu => document!("system_menu", before: PROGRESSION_STYLE),
            Self::MessageBox => document!("message_box", before: PROGRESSION_STYLE),
            Self::Login => document!("login"),
            Self::ServerSelect => document!("server_select"),
            Self::Characters => document!("characters"),
        }
    }

    fn owns_pointer(self, id: &str) -> bool {
        match self {
            Self::Hud => id.starts_with("hud-player") || id.starts_with("hud-quest"),
            Self::Quickbars => id.starts_with("quickbar") || id.starts_with("quick-slot-"),
            Self::Minimap => id.starts_with("minimap-"),
            Self::Chat => id.starts_with("chat-") && id != "chat-root",
            Self::Inventory => [
                "inventory-",
                "costume-",
                "equip-slot-",
                "ammo-slot-",
                "vehicle-slot-",
            ]
            .iter()
            .any(|prefix| id.starts_with(prefix)),
            Self::CharacterInfo => id.starts_with("character-") && id != "character-root",
            Self::AchievementTitles => id.starts_with("titles-") && id != "titles-root",
            Self::Skills => id.starts_with("skills-") && id != "skills-root",
            Self::SkillTree => id.starts_with("skill-tree-") && id != "skill-tree-root",
            Self::Quests => id.starts_with("quests-") && id != "quests-root",
            Self::Pets => id.starts_with("pets-") && id != "pets-root",
            Self::EventCalendar => id.starts_with("event-calendar-") && id != "event-calendar-root",
            Self::Roulette => id.starts_with("roulette-") && id != "roulette-root",
            Self::DungeonFinder => id.starts_with("dungeon-finder-") && id != "dungeon-finder-root",
            Self::DungeonLeaderboard => {
                id.starts_with("dungeon-leaderboard-") && id != "dungeon-leaderboard-root"
            }
            Self::CharacterPreview => {
                id.starts_with("character-preview-") && id != "character-preview-root"
            }
            Self::Clan => id.starts_with("clan-") && id != "clan-root",
            Self::Friends => id.starts_with("friends-") && id != "friends-root",
            Self::ItemMall => id.starts_with("item-mall-") && id != "item-mall-root",
            Self::PersonalStore => id.starts_with("personal-store-") && id != "personal-store-root",
            Self::PersonalStoreSetup => id.starts_with("store-setup-") && id != "store-setup-root",
            Self::Craft | Self::CraftShopSetup | Self::InscribeScroll | Self::Disassemble => {
                id.starts_with("artisan-") && id != "artisan-root"
            }
            Self::NpcStore => id.starts_with("npc-store-") && id != "npc-store-root",
            Self::Bank => id.starts_with("bank-") && id != "bank-root",
            Self::Conversation => id.starts_with("npc-chat-") && id != "npc-chat-root",
            Self::Help => id.starts_with("help-") && id != "help-root",
            Self::AdminPanel => id.starts_with("admin-panel-") && id != "admin-panel-root",
            Self::AruaGuide => id.starts_with("arua-") && id != "arua-guide-root",
            Self::AruaCatalog => id.starts_with("arua-catalog-") && id != "arua-catalog-root",
            Self::Respawn => id.starts_with("respawn-"),
            Self::Menu => id.starts_with("hud-menu-"),
            Self::Settings => id.starts_with("options-"),
            Self::SystemMenu => id.starts_with("system-menu-"),
            Self::MessageBox => id.starts_with("message-box-"),
            Self::Login => id.starts_with("login-") && id != "login-root",
            Self::ServerSelect => id.starts_with("server-select-") && id != "server-select-root",
            Self::Characters => id.starts_with("characters-") && id != "characters-root",
        }
    }

    fn reports_activation(self, id: &str) -> bool {
        match self {
            Self::Hud
            | Self::Menu
            | Self::Settings
            | Self::Quests
            | Self::Pets
            | Self::EventCalendar
            | Self::Roulette
            | Self::DungeonFinder
            | Self::Clan
            | Self::Friends
            | Self::ItemMall
            | Self::Craft
            | Self::CraftShopSetup
            | Self::InscribeScroll
            | Self::Disassemble
            | Self::Help
            | Self::AdminPanel
            | Self::Login
            | Self::ServerSelect
            | Self::Characters => self.owns_pointer(id),
            Self::PersonalStore => matches!(
                id,
                "personal-store-close"
                    | "personal-store-for-sale"
                    | "personal-store-wanted"
                    | "personal-store-inventory"
                    | "personal-store-confirm"
                    | "personal-store-cancel"
            ),
            // Slots and text fields have separate native hit-only controls.
            Self::PersonalStoreSetup => {
                matches!(
                    id,
                    "store-setup-close"
                        | "store-setup-sell"
                        | "store-setup-buy"
                        | "store-setup-buy-edit"
                        | "store-setup-inventory"
                        | "store-setup-reset"
                        | "store-setup-start"
                        | "store-setup-cancel"
                        | "store-setup-offline"
                        | "store-setup-stop"
                        | "store-setup-editor-close"
                        | "store-setup-editor-del"
                        | "store-setup-editor-max"
                        | "store-setup-editor-ok"
                        | "store-setup-editor-cancel"
                        | "store-setup-confirmation-ok"
                        | "store-setup-confirmation-cancel"
                ) || id
                    .strip_prefix("store-setup-digit-")
                    .is_some_and(|digit| matches!(digit.as_bytes(), [b'0'..=b'9']))
            }
            Self::NpcStore => matches!(
                id,
                "npc-store-close"
                    | "npc-store-close-store"
                    | "npc-store-buy"
                    | "npc-store-sell"
                    | "npc-store-clear-buy"
                    | "npc-store-clear-sell"
                    | "npc-store-tab-0"
                    | "npc-store-tab-1"
                    | "npc-store-tab-2"
                    | "npc-store-tab-3"
            ),
            Self::Bank => {
                matches!(
                    id,
                    "bank-close"
                        | "bank-done"
                        | "bank-sort"
                        | "bank-deposit"
                        | "bank-withdraw"
                        | "bank-amount-ok"
                        | "bank-amount-cancel"
                        | "bank-amount-close"
                        | "bank-amount-max"
                        | "bank-amount-del"
                ) || id
                    .strip_prefix("bank-tab-")
                    .is_some_and(|tab| matches!(tab.as_bytes(), [b'0'..=b'4']))
                    || id
                        .strip_prefix("bank-digit-")
                        .is_some_and(|digit| matches!(digit.as_bytes(), [b'0'..=b'9']))
            }
            Self::Conversation => {
                matches!(id, "npc-chat-close" | "npc-chat-end")
                    || id.strip_prefix("npc-chat-reply-").is_some_and(|index| {
                        !index.is_empty() && index.bytes().all(|byte| byte.is_ascii_digit())
                    })
            }
            Self::DungeonLeaderboard => {
                matches!(
                    id,
                    "dungeon-leaderboard-refresh" | "dungeon-leaderboard-close"
                )
            }
            Self::CharacterPreview => {
                matches!(id, "character-preview-close" | "character-preview-reset")
                    || id.starts_with("character-preview-remove-")
            }
            Self::SystemMenu => matches!(
                id,
                "system-menu-close"
                    | "system-menu-options"
                    | "system-menu-support"
                    | "system-menu-character-select"
                    | "system-menu-logout"
            ),
            Self::MessageBox => matches!(id, "message-box-ok" | "message-box-cancel"),
            Self::Respawn => matches!(id, "respawn-save-town" | "respawn-current-field"),
            Self::AruaGuide => matches!(
                id,
                "arua-offer-start"
                    | "arua-offer-dismiss"
                    | "arua-step-open"
                    | "arua-step-next"
                    | "arua-step-pause"
                    | "arua-step-all"
            ),
            Self::AruaCatalog => {
                matches!(id, "arua-catalog-close" | "arua-catalog-suggestions")
                    || id.starts_with("arua-catalog-lesson-")
            }
            // Tabs have RmlUi default actions; slot actions belong to the hit-only Rust widgets.
            Self::Quickbars => matches!(id, "quickbar-lock" | "quickbar2-lock"),
            Self::Minimap => matches!(
                id,
                "minimap-expand"
                    | "minimap-close"
                    | "minimap-calendar"
                    | "minimap-roulette"
                    | "minimap-dungeon"
                    | "minimap-zoom-in"
                    | "minimap-zoom-out"
            ),
            Self::Chat => matches!(
                id,
                "chat-close"
                    | "chat-send"
                    | "chat-tab-all"
                    | "chat-tab-clan"
                    | "chat-tab-party"
                    | "chat-tab-whisper"
                    | "chat-tab-discord"
            ),
            Self::Inventory => matches!(
                id,
                "inventory-close"
                    | "inventory-preview"
                    | "inventory-drop-zulies"
                    | "inventory-sort-0"
                    | "inventory-sort-1"
                    | "inventory-sort-2"
            ),
            Self::CharacterInfo => {
                matches!(
                    id,
                    "character-close" | "character-exp-toggle" | "character-titles"
                ) || id.starts_with("character-plus-")
            }
            Self::AchievementTitles => {
                matches!(
                    id,
                    "titles-close"
                        | "titles-challenge"
                        | "titles-event"
                        | "titles-equip"
                        | "titles-remove"
                ) || id.starts_with("titles-row-")
            }
            // Icon selection, double-click and drag share a single native hit-only widget.
            Self::Skills => {
                matches!(
                    id,
                    "skills-close"
                        | "skills-tree"
                        | "skills-use"
                        | "skills-tab-basic"
                        | "skills-tab-job"
                        | "skills-tab-unique"
                        | "skills-tab-active"
                        | "skills-tab-passive"
                ) || id.starts_with("skills-upgrade-")
            }
            Self::SkillTree => {
                matches!(
                    id,
                    "skill-tree-close"
                        | "skill-tree-branch-0"
                        | "skill-tree-branch-1"
                        | "skill-tree-branch-2"
                        | "skill-tree-branch-3"
                ) || id.starts_with("skill-tree-learn-")
                    || id.starts_with("skill-tree-upgrade-")
            }
        }
    }

    fn popup(self) -> Option<PopupSpec> {
        let (root, window, title, size) = match self {
            Self::CharacterInfo => (
                "character-root",
                "character-window",
                "character-titlebar",
                [500.0, 382.0],
            ),
            Self::AchievementTitles => (
                "titles-root",
                "titles-window",
                "titles-titlebar",
                [440.0, 492.0],
            ),
            Self::Skills => (
                "skills-root",
                "skills-window",
                "skills-titlebar",
                [458.0, 424.0],
            ),
            Self::SkillTree => (
                "skill-tree-root",
                "skill-tree-window",
                "skill-tree-titlebar",
                [420.0, 550.0],
            ),
            Self::Quests => (
                "quests-root",
                "quests-window",
                "quests-titlebar",
                [565.0, 500.0],
            ),
            Self::Pets => ("pets-root", "pets-window", "pets-titlebar", [520.0, 545.0]),
            Self::EventCalendar => (
                "event-calendar-root",
                "event-calendar-window",
                "event-calendar-titlebar",
                [615.0, 480.0],
            ),
            Self::Roulette => (
                "roulette-root",
                "roulette-window",
                "roulette-titlebar",
                [465.0, 490.0],
            ),
            Self::DungeonFinder => (
                "dungeon-finder-root",
                "dungeon-finder-window",
                "dungeon-finder-titlebar",
                [500.0, 535.0],
            ),
            Self::DungeonLeaderboard => (
                "dungeon-leaderboard-root",
                "dungeon-leaderboard-window",
                "dungeon-leaderboard-titlebar",
                [550.0, 402.0],
            ),
            Self::CharacterPreview => (
                "character-preview-root",
                "character-preview-window",
                "character-preview-titlebar",
                [550.0, 475.0],
            ),
            Self::Clan => ("clan-root", "clan-window", "clan-titlebar", [655.0, 510.0]),
            Self::Friends => (
                "friends-root",
                "friends-window",
                "friends-titlebar",
                [390.0, 470.0],
            ),
            Self::ItemMall => (
                "item-mall-root",
                "item-mall-window",
                "item-mall-titlebar",
                [655.0, 520.0],
            ),
            Self::PersonalStore => (
                "personal-store-root",
                "personal-store-window",
                "personal-store-titlebar",
                [340.0, 334.0],
            ),
            Self::PersonalStoreSetup => (
                "store-setup-root",
                "store-setup-window",
                "store-setup-titlebar",
                [268.0, 410.0],
            ),
            Self::Craft => return Some(PopupSpec::artisan([530.0, 500.0])),
            Self::CraftShopSetup => return Some(PopupSpec::artisan([330.0, 375.0])),
            Self::InscribeScroll => return Some(PopupSpec::artisan([320.0, 340.0])),
            Self::Disassemble => return Some(PopupSpec::artisan([320.0, 380.0])),
            Self::NpcStore => (
                "npc-store-root",
                "npc-store-window",
                "npc-store-titlebar",
                [420.0, 560.0],
            ),
            Self::Bank => ("bank-root", "bank-window", "bank-titlebar", [390.0, 448.0]),
            Self::Conversation => (
                "npc-chat-root",
                "npc-chat-window",
                "npc-chat-titlebar",
                [450.0, 560.0],
            ),
            Self::Help => ("help-root", "help-window", "help-titlebar", [565.0, 430.0]),
            Self::AdminPanel => (
                "admin-panel-root",
                "admin-panel-window",
                "admin-panel-titlebar",
                [720.0, 565.0],
            ),
            Self::AruaGuide => (
                "arua-guide-root",
                "arua-step-window",
                "arua-step-titlebar",
                [324.0, 410.0],
            ),
            Self::AruaCatalog => (
                "arua-catalog-root",
                "arua-catalog-window",
                "arua-catalog-titlebar",
                [570.0, 510.0],
            ),
            Self::Settings => (
                "options-root",
                "options-window",
                "options-titlebar",
                [680.0, 640.0],
            ),
            _ => return None,
        };
        Some(PopupSpec {
            root,
            window,
            title,
            size: egui::Vec2::from(size),
        })
    }
}

struct PopupSpec {
    root: &'static str,
    window: &'static str,
    title: &'static str,
    size: egui::Vec2,
}

impl PopupSpec {
    fn artisan(size: [f32; 2]) -> Self {
        Self {
            root: "artisan-root",
            window: "artisan-window",
            title: "artisan-titlebar",
            size: egui::Vec2::from(size),
        }
    }
}

#[derive(Default)]
struct PopupPosition {
    saved: Option<egui::Vec2>,
    grab_offset: Option<egui::Vec2>,
}

struct Document {
    kind: Kind,
    name: &'static str,
    id: DocumentId,
    known_ids: Vec<String>,
    structures: HashMap<String, String>,
    applied: Fields,
    form: BTreeMap<String, (ControlState, String)>,
    theme_root: String,
    popup_position: PopupPosition,
    follow_end: HashSet<String>,
    visible: bool,
}

impl Document {
    fn load(context: &mut Context, kind: Kind, read: &ReadAsset<'_>) -> Result<Self> {
        let (name, document, styles) = kind.template();
        let rml = document.read_text(read)?;
        let theme_root = rml
            .split_once("<body id=\"")
            .and_then(|(_, body)| body.split_once('"'))
            .map(|(id, _)| id.to_owned())
            .with_context(|| format!("missing body ID in {name}"))?;
        let mut css = String::new();
        for &style in styles {
            css.push_str(&style.read_text(read)?);
        }
        css.push('\n');
        css.push_str(&CLASSIC_STYLE.read_text(read)?);
        let (mut rml, css) = (use_logical_units(&rml), use_logical_units(&css));
        let link = styles
            .iter()
            .find_map(|style| {
                let (_, file) = style.path.rsplit_once('/')?;
                let link = format!("<link type=\"text/rcss\" href=\"{file}\" />");
                rml.contains(&link).then_some(link)
            })
            .with_context(|| format!("missing stylesheet link in {name}"))?;
        rml = rml.replace(&link, &format!("<style>{css}</style>"));
        let id = context
            .load_document(&format!("rmlui/{name}.rml"), &rml, "")
            .with_context(|| format!("load RmlUi document {}", document.path))?;
        let known_ids = rml
            .split(" id=\"")
            .skip(1)
            .filter_map(|attr| attr.split_once('"').map(|(value, _)| value.to_owned()))
            .collect();
        Ok(Self {
            kind,
            name,
            id,
            known_ids,
            structures: HashMap::new(),
            applied: Fields::new(),
            form: BTreeMap::new(),
            theme_root,
            popup_position: PopupPosition::default(),
            follow_end: HashSet::new(),
            visible: false,
        })
    }

    fn place_popup(
        &mut self,
        ctx: &egui::Context,
        panel: &mut Panel,
        enabled: bool,
        rank: Option<usize>,
        inventory: Option<egui::Rect>,
    ) {
        let Some(popup) = self.kind.popup() else {
            return;
        };
        let position = &mut self.popup_position;
        let screen = ctx.screen_rect();
        if let Some((window, title)) = panel
            .rect(popup.window)
            .zip(panel.rect(popup.title))
            .filter(|_| enabled)
        {
            // Artisan titlebar IDs are shared across documents, unlike their drag state.
            let response = with_hit_ui(ctx, self.name, title, true, |ui| {
                ui.interact_with_hovered(
                    title,
                    panel.hovered() == Some(popup.title) && ui.rect_contains_pointer(title),
                    ui.id(),
                    egui::Sense::drag(),
                )
            });
            if response.drag_started_by(egui::PointerButton::Primary) {
                position.grab_offset = response.interact_pointer_pos().map(|pos| pos - window.min);
            }
            if response.dragged_by(egui::PointerButton::Primary) {
                if let Some((pointer, offset)) =
                    response.interact_pointer_pos().zip(position.grab_offset)
                {
                    position.saved = Some(pointer - offset - screen.min);
                }
            } else {
                position.grab_offset = None;
            }
        } else {
            position.grab_offset = None;
        }

        if panel.visible {
            let margin = egui::Vec2::splat(6.0).min(screen.size() * 0.25);
            let mut size = popup.size.min(screen.size() - 2.0 * margin);
            let height_property = match self.kind {
                Kind::AruaGuide => {
                    size.y = size.y.min(screen.height() * 0.55);
                    "max-height"
                }
                Kind::Conversation => {
                    // The web's 30%-from-top position leaves the world visible above the dialogue.
                    size.y = size.y.min(screen.height() * 0.68);
                    "max-height"
                }
                _ => "height",
            };
            let center = 0.5 * (screen.size() - size);
            let default = match self.kind {
                Kind::CharacterInfo => egui::vec2(500.0, 100.0),
                // Offset the centered web defaults so both dialogs can be used together.
                Kind::Skills => center + egui::vec2(-240.0, 60.0),
                Kind::SkillTree => center + egui::vec2(255.0, 0.0),
                Kind::DungeonLeaderboard => center + egui::vec2(60.0, 20.0),
                Kind::CharacterPreview => center + egui::vec2(230.0, 18.0),
                Kind::ItemMall => center - egui::vec2(125.0, 10.0),
                Kind::Friends => center - egui::vec2(160.0, 65.0),
                Kind::Conversation => egui::vec2(center.x, screen.height() * 0.30),
                Kind::PersonalStoreSetup | Kind::Craft | Kind::Disassemble | Kind::Bank => {
                    let centered = egui::Rect::from_min_size(screen.min + center, size);
                    if let Some(bag) = inventory.filter(|bag| centered.intersects(*bag)) {
                        let min = bag.min - screen.min - size - margin;
                        let max = bag.max - screen.min + margin;
                        let limit = screen.size() - size - margin;
                        // Prefer the nearest position that leaves both windows usable for drag and drop.
                        [
                            egui::vec2(min.x, center.y),
                            egui::vec2(max.x, center.y),
                            egui::vec2(center.x, min.y),
                            egui::vec2(center.x, max.y),
                        ]
                        .into_iter()
                        .filter(|pos| {
                            (margin.x..=limit.x).contains(&pos.x)
                                && (margin.y..=limit.y).contains(&pos.y)
                        })
                        .min_by(|a, b| {
                            (*a - center)
                                .length_sq()
                                .total_cmp(&(*b - center).length_sq())
                        })
                        .unwrap_or(center)
                    } else {
                        center
                    }
                }
                Kind::AruaGuide => {
                    egui::vec2(screen.width() - size.x - 12.0, screen.height() * 0.42)
                }
                Kind::Settings
                | Kind::AruaCatalog
                | Kind::AchievementTitles
                | Kind::Quests
                | Kind::Pets
                | Kind::EventCalendar
                | Kind::Roulette
                | Kind::DungeonFinder
                | Kind::Clan
                | Kind::PersonalStore
                | Kind::CraftShopSetup
                | Kind::InscribeScroll
                | Kind::NpcStore
                | Kind::Help
                | Kind::AdminPanel => center,
                _ => unreachable!(),
            };
            let origin = position
                .saved
                .unwrap_or(default)
                .max(margin)
                .min(screen.size() - size - margin);
            for (name, value) in [
                ("left", origin.x),
                ("top", origin.y),
                ("width", size.x),
                (height_property, size.y),
            ] {
                panel.set_property(popup.window, name, format!("{value:.3}dp"));
            }
            if let Some(rank) = rank {
                let fraction = (rank + 1) as f32 / STACKED_POPUPS.len() as f32;
                let z = match self.kind {
                    Kind::Quests
                    | Kind::Pets
                    | Kind::EventCalendar
                    | Kind::Roulette
                    | Kind::DungeonFinder
                    | Kind::DungeonLeaderboard
                    | Kind::CharacterPreview
                    | Kind::Clan
                    | Kind::Friends
                    | Kind::ItemMall
                    | Kind::PersonalStore
                    | Kind::PersonalStoreSetup
                    | Kind::Craft
                    | Kind::CraftShopSetup
                    | Kind::InscribeScroll
                    | Kind::Disassemble
                    | Kind::NpcStore
                    | Kind::Bank
                    | Kind::Conversation
                    | Kind::Help
                    | Kind::AdminPanel => {
                        // Above the expanded map and collapsed launcher, below the tutorial catalogue (2.1).
                        2.0 + 0.09 * fraction
                    }
                    _ => 1.0 + 0.35 * fraction,
                };
                panel.set_property(popup.root, "z-index", format!("{z:.3}"));
            }
        }
    }

    fn synchronize(
        &mut self,
        context: &mut Context,
        panel: &mut Panel,
        atlases: &mut Atlases,
        view: View,
        menu_open: bool,
        theme: UiTheme,
    ) -> Result<()> {
        panel.set_class(&self.theme_root, "rose-classic", theme == UiTheme::Classic);
        let visible = panel.visible
            && !(menu_open
                && (self.kind.popup().is_some()
                    || matches!(
                        self.kind,
                        Kind::Hud | Kind::Quickbars | Kind::Chat | Kind::Minimap | Kind::Respawn
                    )));
        if visible != self.visible {
            if visible {
                context.show(self.id)?;
            } else {
                context.hide(self.id)?;
            }
            self.visible = visible;
        }
        if self.kind == Kind::Menu {
            panel.set_class("rose-hud-menu", "hud-menu-collapsed", !menu_open);
        }
        if self.kind == Kind::Minimap {
            let markup = panel.map_image.and_then(|image| {
                let (source, _) = atlases.by_id.get(&image.texture)?;
                let rect = image.rect;
                Some(format!("<img src=\"{source}\" style=\"left:{:.3}dp;top:{:.3}dp;width:{:.3}dp;height:{:.3}dp;\" />",
                    rect.left(), rect.top(), rect.width(), rect.height()))
            });
            panel.set_markup("minimap-image", markup.unwrap_or_default());
        }
        if let Some(buffs) = panel.buffs.take() {
            let mut markup = String::new();
            for (index, buff) in buffs.iter().enumerate() {
                let id = format!("hud-player-buff-{index}");
                let class = if buff.expiring {
                    "hud-buff-icon expiring"
                } else {
                    "hud-buff-icon"
                };
                if let Some(image) = buff
                    .sprite
                    .as_ref()
                    .and_then(|sprite| atlases.image(sprite, class, Some(&id), ""))
                {
                    markup.push_str(&image);
                } else {
                    let initial = if buff.initial.is_ascii_alphanumeric() {
                        buff.initial
                    } else {
                        '?'
                    };
                    let _ = write!(
                        markup,
                        "<div id=\"{id}\" class=\"{class} hud-buff-missing\">{initial}</div>"
                    );
                }
            }
            panel.set_markup("hud-player-buffs", markup);
            // Match the flex tray widths and the icon's 16dp size + 2dp margin in hud.rcss.
            let top = if theme == UiTheme::Classic {
                200
            } else {
                let width = view.dimensions[0] as f32 / view.scale;
                let tray_width = if width <= 480.0 { 110 } else { 184 };
                let pitch = 18;
                let extra_rows = buffs.len().saturating_sub(1) / (tray_width / pitch);
                108 + extra_rows * pitch
            };
            panel.set_property("hud-quest-tracker", "top", format!("{top}dp"));
        }
        if let Some((container, markup)) = panel
            .structure
            .take()
            .filter(|(container, markup)| self.structures.get(container) != Some(markup))
        {
            context
                .set_inner_rml(self.id, &container, &markup)
                .with_context(|| format!("mount RmlUi content in {container}"))?;
            // The replacement subtree has not received any of the old field updates.
            self.applied.clear();
            self.form.clear();
            self.structures.insert(container, markup);
        }
        for (id, image) in std::mem::take(&mut panel.images) {
            let decorator = if let Some(image) = image.filter(|image| !image.size.contains(&0)) {
                atlases.register_atlas(context, image.texture, image.size)?;
                atlases
                    .by_id
                    .get(&image.texture)
                    .map(|(source, _)| format!("image({source})"))
            } else {
                None
            };
            panel.set_property(id, "decorator", decorator.unwrap_or_else(|| "none".into()));
        }
        for (id, slot) in std::mem::take(&mut panel.slots) {
            let quick = self.kind == Kind::Quickbars;
            if quick {
                let percent = slot.cooldown.unwrap_or(0.0).clamp(0.0, 1.0) * 100.0;
                panel.set_property(format!("{id}-cooldown"), "height", format!("{percent:.2}%"));
            }
            let markup = atlases.slot(&slot, !quick);
            panel.set_markup(if quick { format!("{id}-content") } else { id }, markup);
        }
        for ((id, field), value) in std::mem::take(&mut panel.fields) {
            let key = (id, field);
            if self.applied.get(&key) == Some(&value) {
                continue;
            }
            let (id, field) = &key;
            match field {
                Field::Text => context.set_text(self.id, id, &value),
                Field::Markup => context.set_inner_rml(self.id, id, &value),
                Field::MarkupFollowEnd => {
                    self.follow_end.insert(id.clone());
                    context.set_inner_rml(self.id, id, &value)
                }
                Field::Class(class) => context.set_class(self.id, id, class, value == "1"),
                Field::Property(property) => context.set_property(self.id, id, property, &value),
            }
            .with_context(|| format!("RmlUi element {id}, {field:?}"))?;
            self.applied.insert(key, value);
        }
        for (id, desired) in std::mem::take(&mut panel.controls) {
            if self
                .form
                .get(&id)
                .is_some_and(|(previous, _)| *previous == desired)
            {
                continue;
            }
            context
                .set_form_control(self.id, &id, &desired.value, desired.disabled)
                .with_context(|| format!("update RmlUi form control {id}"))?;
            let value = context.form_value(self.id, &id)?;
            self.form.insert(id, (desired, value));
        }
        Ok(())
    }

    fn read_form_changes(&mut self, context: &mut Context, panel: &mut Panel) -> Result<()> {
        for (id, (state, observed)) in &mut self.form {
            if !state.disabled {
                let value = context.form_value(self.id, id)?;
                if *observed != value {
                    observed.clone_from(&value);
                    panel.form_changes.insert(id.clone(), value);
                }
            }
        }
        Ok(())
    }

    fn scroll_changed_histories(&self, context: &mut Context) -> Result<()> {
        if self.visible {
            for id in &self.follow_end {
                context.scroll_to_bottom(self.id, id)?;
            }
        }
        Ok(())
    }

    fn record_boxes(&self, context: &mut Context, panel: &mut Panel, view: View) -> Result<()> {
        panel.boxes.clear();
        if self.visible {
            for id in self.known_ids.iter().chain(&panel.slot_boxes) {
                if let Some(rect) = context.element_box(self.id, id)? {
                    let rect = egui::Rect::from_min_max(view.point(rect.min), view.point(rect.max));
                    if rect.is_positive() {
                        panel.boxes.insert(id.clone(), rect);
                    }
                }
            }
        }
        Ok(())
    }
}

fn use_logical_units(markup: &str) -> String {
    lazy_static::lazy_static! {
        static ref PX: regex::Regex = regex::Regex::new(r"(@spritesheet[^}]*\})|([0-9])px\b").unwrap();
    }
    // Atlas coordinates are source texels, not layout units.
    PX.replace_all(markup, |captures: &regex::Captures<'_>| {
        captures.get(1).map_or_else(
            || format!("{}dp", &captures[2]),
            |sheet| sheet.as_str().to_owned(),
        )
    })
    .into_owned()
}

fn load_fonts(context: &mut Context, read: &ReadAsset<'_>) -> Result<()> {
    let bundled = read(BUNDLED_FONT)?;
    let load_fallback = |context: &mut Context, family, weight, fallback| -> Result<()> {
        context
            .load_font_memory(
                &bundled,
                family,
                FontOptions {
                    weight,
                    fallback,
                    ..Default::default()
                },
            )
            .with_context(|| format!("load RmlUi font {} as {family}", BUNDLED_FONT.path))?;
        Ok(())
    };
    if cfg!(target_os = "macos") {
        let dir = std::path::Path::new("/System/Library/Fonts/Supplemental");
        if context
            .load_font_path(dir.join("Tahoma.ttf"), false)
            .is_ok()
        {
            if context
                .load_font_path(dir.join("Tahoma Bold.ttf"), false)
                .is_err()
            {
                load_fallback(context, "Tahoma", 700, false)?;
            }
            if context
                .load_font_path(dir.join("Georgia.ttf"), false)
                .is_err()
            {
                load_fallback(context, "Georgia", 400, false)?;
            }
            return load_fallback(context, "Rose Fallback", 400, true);
        }
    }
    load_fallback(context, "Tahoma", 400, true)?;
    load_fallback(context, "Tahoma", 700, false)?;
    load_fallback(context, "Georgia", 400, false)
}

fn create_context(read: &ReadAsset<'_>, message_box: bool) -> Result<Context> {
    let mut context = Context::new([1280, 720], 1.0)?;
    load_fonts(&mut context, read)?;
    for &(source, size, _) in CHROME_ATLASES {
        context.register_external_texture(source, size)?;
    }
    if message_box {
        context.register_external_texture(MESSAGE_BOX_MARKER, [1, 1])?;
    }
    Ok(context)
}

fn decode_chrome_atlas(
    asset: Asset,
    size: [u32; 2],
    read: &ReadAsset<'_>,
) -> Result<image::RgbaImage> {
    let data = read(asset)?;
    let image = image::load_from_memory_with_format(&data, image::ImageFormat::Tga)
        .with_context(|| format!("decode RmlUi atlas {}", asset.path))?
        .into_rgba8();
    ensure!(
        [image.width(), image.height()] == size,
        "unexpected atlas dimensions for {} (expected {size:?}, got {:?})",
        asset.path,
        [image.width(), image.height()]
    );
    Ok(image)
}

#[derive(Default)]
struct Atlases {
    by_id: HashMap<egui::TextureId, (String, [u32; 2])>,
    by_name: HashMap<String, egui::TextureId>,
}

impl Atlases {
    fn register<'a>(
        &mut self,
        context: &mut Context,
        textures: impl Iterator<Item = &'a UiTexture>,
    ) -> Result<()> {
        for texture in textures {
            let Some(size) = texture
                .size
                .filter(|size| size.is_finite() && size.x >= 1.0 && size.y >= 1.0)
            else {
                continue;
            };
            self.register_atlas(context, texture.texture_id, [size.x as u32, size.y as u32])?;
        }
        Ok(())
    }

    fn register_atlas(
        &mut self,
        context: &mut Context,
        texture_id: egui::TextureId,
        dimensions: [u32; 2],
    ) -> Result<()> {
        if self.by_id.contains_key(&texture_id) {
            return Ok(());
        }
        let egui::TextureId::User(id) = texture_id else {
            return Ok(());
        };
        let source = format!("?rose-atlas-{id}");
        context.register_external_texture(&source, dimensions)?;
        self.by_name.insert(source.clone(), texture_id);
        self.by_id.insert(texture_id, (source, dimensions));
        Ok(())
    }

    fn image(
        &self,
        sprite: &UiSprite,
        class: &str,
        id: Option<&str>,
        style: &str,
    ) -> Option<String> {
        let (source, [w, h]) = self.by_id.get(&sprite.texture_id)?;
        // Keep the original half-texel inset; rounding it to whole pixels samples adjacent cells.
        let x = sprite.uv.min.x * *w as f32;
        let y = sprite.uv.min.y * *h as f32;
        let width = sprite.uv.width() * *w as f32;
        let height = sprite.uv.height() * *h as f32;
        if ![x, y, width, height]
            .into_iter()
            .all(|n| n.is_finite() && n >= 0.0)
        {
            return None;
        }
        let id = id.map_or_else(String::new, |id| format!(" id=\"{id}\""));
        Some(format!("<img{id} class=\"{class}\" src=\"{source}\" rect=\"{x} {y} {width} {height}\" style=\"{style}\"/>"))
    }

    fn slot(&self, slot: &SlotVisual, with_cooldown: bool) -> String {
        let Some(mut markup) = slot.sprite.as_ref().and_then(|sprite| {
            self.image(
                sprite,
                "slot-icon",
                None,
                if slot.broken {
                    "image-color: #ff8080;"
                } else {
                    ""
                },
            )
        }) else {
            return String::new();
        };
        if let Some(socket) = &slot.socket {
            let style = format!(
                "position:absolute; left:0; top:0; width:{}dp; height:{}dp; pointer-events:none;",
                socket.width, socket.height
            );
            if let Some(mark) = self.image(socket, "slot-socket", None, &style) {
                markup.push_str(&mark);
            }
        }
        if with_cooldown {
            if let Some(remaining) = slot.cooldown.filter(|p| *p > 0.0) {
                let percent = remaining.clamp(0.0, 1.0) * 100.0;
                let _ = write!(markup, "<div style=\"position:absolute; top:0;left:0;width:100%;height:{percent:.2}%;background-color:#000a;pointer-events:none;\"/>");
            }
        }
        if let Some(quantity) = slot.quantity {
            let _ = write!(markup, "<div class=\"slot-count\">{quantity}</div>");
        }
        markup
    }
}

#[derive(Clone, Copy, PartialEq)]
struct View {
    origin: egui::Pos2,
    scale: f32,
    dimensions: [u32; 2],
}

impl View {
    fn from_egui(ctx: &egui::Context) -> Option<Self> {
        let screen = ctx.screen_rect();
        let scale = ctx.pixels_per_point();
        let dimensions = [
            (screen.width() * scale).round() as u32,
            (screen.height() * scale).round() as u32,
        ];
        (!dimensions.contains(&0)).then_some(Self {
            origin: screen.min,
            scale,
            dimensions,
        })
    }

    fn point(self, [x, y]: [f32; 2]) -> egui::Pos2 {
        self.origin + egui::vec2(x / self.scale, y / self.scale)
    }

    fn pixel(self, pos: egui::Pos2) -> [f32; 2] {
        let p = (pos - self.origin) * self.scale;
        [p.x, p.y]
    }
}

/// The docked map needs a round viewport. Clip its one textured quad against
/// a convex polygon and interpolate UVs; the bridge still uses only scissors.
fn mask_minimap_quad(mesh: egui::Mesh, viewport: egui::Rect) -> egui::Mesh {
    let mut result = egui::Mesh::with_texture(mesh.texture_id);
    let bounds = mesh.calc_bounds();
    if !bounds.is_positive() || !viewport.is_positive() || !bounds.intersects(viewport) {
        return result;
    }
    let radius = viewport.width().min(viewport.height()) * 0.5;
    let mut polygon: Vec<_> = (0..64)
        .map(|i| {
            let angle = i as f32 * std::f32::consts::TAU / 64.0;
            let (sin, cos) = angle.sin_cos();
            viewport.center() + egui::vec2(cos, sin) * radius
        })
        .collect();
    let mut clipped = Vec::with_capacity(polygon.len() + 4);
    for (x_axis, edge, sign) in [
        (true, bounds.left(), 1.0),
        (true, bounds.right(), -1.0),
        (false, bounds.top(), 1.0),
        (false, bounds.bottom(), -1.0),
    ] {
        let Some(&last) = polygon.last() else {
            return result;
        };
        let distance = |pos: egui::Pos2| ((if x_axis { pos.x } else { pos.y }) - edge) * sign;
        let (mut previous, mut a) = (last, distance(last));
        for point in polygon.drain(..) {
            let b = distance(point);
            if (a >= 0.0) != (b >= 0.0) {
                clipped.push(previous + (point - previous) * (a / (a - b)));
            }
            if b >= 0.0 {
                clipped.push(point);
            }
            (previous, a) = (point, b);
        }
        std::mem::swap(&mut polygon, &mut clipped);
    }
    let mut uv = egui::Rect::NOTHING;
    for vertex in &mesh.vertices {
        uv.extend_with(vertex.uv);
    }
    let color = mesh.vertices[0].color;
    result.vertices.extend(polygon.into_iter().map(|pos| {
        let offset = pos - bounds.min;
        egui::epaint::Vertex {
            pos,
            uv: uv.min
                + egui::vec2(
                    uv.width() * offset.x / bounds.width(),
                    uv.height() * offset.y / bounds.height(),
                ),
            color,
        }
    }));
    result
        .indices
        .extend((2..result.vertices.len() as u32).flat_map(|i| [0, i - 1, i]));
    result
}

fn generated_texture_image(size: [u32; 2], rgba: &[u8]) -> egui::ColorImage {
    // RmlUi premultiplies the RGBA bytes directly. egui premultiplies in linear
    // space, and bevy_egui undoes that before upload. Passing RmlUi's bytes
    // through as-is darkens partially covered glyph texels.
    let pixels = rgba
        .chunks_exact(4)
        .map(|px| match px[3] {
            0 => egui::Color32::TRANSPARENT,
            255 => egui::Color32::from_rgb(px[0], px[1], px[2]),
            alpha => {
                let a = u16::from(alpha);
                let unpremultiply =
                    |channel| ((u16::from(channel) * 255 + a / 2) / a).min(255) as u8;
                egui::Color32::from_rgba_unmultiplied(
                    unpremultiply(px[0]),
                    unpremultiply(px[1]),
                    unpremultiply(px[2]),
                    alpha,
                )
            }
        })
        .collect();
    egui::ColorImage {
        size: size.map(|n| n as usize),
        pixels,
    }
}

#[derive(Default)]
struct Compositor {
    generated: HashMap<TextureId, egui::TextureHandle>,
}

impl Compositor {
    fn paint(
        &mut self,
        ctx: &egui::Context,
        view: View,
        frame: Frame,
        atlases: &Atlases,
        minimap_clip: Option<(egui::TextureId, egui::Rect)>,
        message_box_visible: bool,
    ) -> Result<()> {
        let mut textures = HashMap::new();
        let mut generated = HashSet::new();
        let mut message_box_marker = None;
        for texture in frame.textures {
            let id = match texture.data {
                TextureData::Generated { rgba } => {
                    generated.insert(texture.id);
                    self.generated
                        .entry(texture.id)
                        .or_insert_with(|| {
                            ctx.load_texture(
                                format!("RmlUi texture {:?}", texture.id),
                                generated_texture_image(texture.size, &rgba),
                                egui::TextureOptions::LINEAR,
                            )
                        })
                        .id()
                }
                TextureData::External { source } if source == MESSAGE_BOX_MARKER => {
                    message_box_marker = Some(texture.id);
                    continue;
                }
                TextureData::External { source } => *atlases
                    .by_name
                    .get(&source)
                    .context("RmlUi texture is not registered with Bevy")?,
            };
            textures.insert(texture.id, id);
        }
        ensure!(
            message_box_marker.is_some() == message_box_visible,
            "invalid RmlUi modal layer marker"
        );
        ensure!(
            frame.batches.iter().all(|draw| draw
                .texture
                .is_none_or(|id| Some(id) == message_box_marker || textures.contains_key(&id))),
            "missing RmlUi draw texture"
        );
        let mut painter = ctx.layer_painter(egui::LayerId::background());
        for draw in frame.batches {
            // The topmost RmlUi document marks the start of its foreground batches
            // so the dialog and its scrim cover native windows as well as the HUD.
            if message_box_marker.is_some() && draw.texture == message_box_marker {
                let layer = message_box_layer();
                ctx.move_to_top(layer);
                painter = ctx.layer_painter(layer);
                continue;
            }
            let texture = draw.texture.map(|id| textures[&id]);
            let mut mesh = egui::epaint::Mesh::with_texture(texture.unwrap_or_default());
            mesh.indices = draw.indices;
            mesh.vertices = draw
                .vertices
                .into_iter()
                .map(|vertex| {
                    let [r, g, b, a] = vertex.rgba;
                    egui::epaint::Vertex {
                        pos: view.point(vertex.position),
                        uv: texture.map_or(egui::epaint::WHITE_UV, |_| {
                            egui::pos2(vertex.uv[0], vertex.uv[1])
                        }),
                        color: egui::Color32::from_rgba_premultiplied(r, g, b, a),
                    }
                })
                .collect();
            let clip = egui::Rect::from_min_max(
                view.point(draw.clip.min.map(|n| n as f32)),
                view.point(draw.clip.max.map(|n| n as f32)),
            );
            if let Some((_, viewport)) = minimap_clip.filter(|(id, _)| Some(*id) == texture) {
                mesh = mask_minimap_quad(mesh, viewport);
            }
            if !mesh.indices.is_empty() {
                painter.with_clip_rect(clip).add(egui::Shape::mesh(mesh));
            }
        }
        self.generated.retain(|id, _| generated.contains(id));
        Ok(())
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct ChatDock {
    width: Option<u32>,
    height: Option<u32>,
    lift: u32,
    compact: bool,
}

impl ChatDock {
    const GAP: f32 = 8.0;

    fn fit(
        preferred: egui::Rect,
        bars: impl IntoIterator<Item = egui::Rect>,
        screen_top: f32,
        tracker_bottom: Option<f32>,
    ) -> Self {
        let gap = Self::GAP;
        let (left, top) = bars
            .into_iter()
            .filter(|bar| preferred.expand(gap).intersects(*bar))
            .fold(
                (preferred.right() + gap, preferred.bottom() + gap),
                |(left, top), bar| (left.min(bar.left()), top.min(bar.top())),
            );
        let side_width = (left - preferred.left() - gap).floor();
        let lift = (preferred.bottom() - top + gap).ceil().max(0.0);
        let mut dock = Self {
            compact: preferred.width() <= 392.0,
            ..Default::default()
        };
        if lift == 0.0 {
            return dock;
        }
        let screen_top = screen_top + gap;
        let tracker_top_limit =
            tracker_bottom.map_or(screen_top, |bottom| (bottom + gap).max(screen_top));
        let min_height = 150.0_f32.min(preferred.height());
        let room_above = preferred.bottom() - lift - tracker_top_limit;
        let mut bottom = preferred.bottom();
        if side_width >= 250.0 || (side_width >= 170.0 && room_above < min_height) {
            dock.width = Some(side_width as u32);
            dock.compact = side_width <= 392.0;
        } else if preferred.bottom() - lift - screen_top >= 112.0_f32.min(min_height) {
            dock.lift = lift as u32;
            bottom -= lift;
        } else {
            return dock;
        }
        // Avoid pushing normally visible quests behind the relocated chat.
        // A very small viewport still needs room for the editor and controls.
        let fit_height = (bottom - tracker_top_limit)
            .max(min_height)
            .min(bottom - screen_top)
            .floor();
        if fit_height < preferred.height() - 0.5 {
            dock.height = Some(fit_height as u32);
        }
        dock
    }
}

struct Runtime {
    context: Context,
    documents: Vec<Document>,
    read_asset: Box<ReadAsset<'static>>,
    atlases: Atlases,
    compositor: Compositor,
    chrome_textures: Vec<egui::TextureHandle>,
    chat_dock: ChatDock,
    popup_order: [Kind; STACKED_POPUPS.len()],
    last_view: Option<View>,
    presented_message_box: Option<egui::Id>,
    failed: bool,
}

impl Runtime {
    fn new(kinds: &[Kind], read_asset: Box<ReadAsset<'static>>) -> Result<Self> {
        let mut context = create_context(&*read_asset, kinds.contains(&Kind::MessageBox))?;
        let documents = kinds
            .iter()
            .copied()
            .map(|kind| Document::load(&mut context, kind, &*read_asset))
            .collect::<Result<Vec<_>>>()?;
        Ok(Self {
            context,
            documents,
            read_asset,
            atlases: Atlases::default(),
            compositor: Compositor::default(),
            chrome_textures: Vec::new(),
            chat_dock: ChatDock::default(),
            popup_order: STACKED_POPUPS,
            last_view: None,
            presented_message_box: None,
            failed: false,
        })
    }

    fn load_chrome_textures(&mut self, ctx: &egui::Context) -> Result<()> {
        for &(source, size, asset) in CHROME_ATLASES {
            if self.atlases.by_name.contains_key(source) {
                continue;
            }
            let image = decode_chrome_atlas(asset, size, &*self.read_asset)?;
            let texture = ctx.load_texture(
                source,
                egui::ColorImage::from_rgba_unmultiplied(size.map(|n| n as usize), &image),
                egui::TextureOptions::LINEAR,
            );
            self.atlases.by_name.insert(source.to_owned(), texture.id());
            self.chrome_textures.push(texture);
        }
        Ok(())
    }

    fn visible_document(&self, kind: Kind) -> Option<DocumentId> {
        self.documents
            .iter()
            .find(|doc| doc.kind == kind && doc.visible)
            .map(|doc| doc.id)
    }

    fn logical_box(&mut self, view: View, doc: DocumentId, id: &str) -> Result<Option<egui::Rect>> {
        Ok(self
            .context
            .element_box(doc, id)?
            .map(|rect| egui::Rect::from_min_max(view.point(rect.min), view.point(rect.max))))
    }

    fn dock_chat(&mut self, view: View) -> Result<bool> {
        let Some(chat) = self.visible_document(Kind::Chat) else {
            return Ok(false);
        };
        let Some(preferred) = self.logical_box(view, chat, "chat-dock")? else {
            return Ok(false);
        };
        let bars = if let Some(bars) = self.visible_document(Kind::Quickbars) {
            [
                self.logical_box(view, bars, "quickbar")?,
                self.logical_box(view, bars, "quickbar2")?,
            ]
        } else {
            [None; 2]
        };
        let tracker = if let Some(hud) = self.visible_document(Kind::Hud) {
            self.logical_box(view, hud, "hud-quest-tracker")?
                .filter(|tracker| {
                    tracker.left() < preferred.right() && tracker.right() > preferred.left()
                })
        } else {
            None
        };
        let dock = ChatDock::fit(
            preferred,
            bars.into_iter().flatten(),
            view.origin.y,
            tracker.map(|rect| rect.bottom()),
        );
        if self.chat_dock == dock {
            return Ok(false);
        }
        let length = |n: Option<u32>| n.map_or_else(|| "100%".to_owned(), |n| format!("{n}dp"));
        self.context
            .set_property(chat, "chat-window", "width", &length(dock.width))?;
        self.context
            .set_property(chat, "chat-window", "height", &length(dock.height))?;
        self.context
            .set_property(chat, "chat-window", "bottom", &format!("{}dp", dock.lift))?;
        self.context
            .set_class(chat, "chat-window", "chat-compact", dock.compact)?;
        self.chat_dock = dock;
        Ok(true)
    }

    fn render_frame(&mut self) -> Result<Frame> {
        self.context.update()?;
        for doc in &self.documents {
            doc.scroll_changed_histories(&mut self.context)?;
        }
        Ok(self.context.render()?)
    }

    fn kind(&self, hit: &Hit) -> Option<Kind> {
        self.documents
            .iter()
            .find(|doc| doc.id == hit.document && doc.visible)
            .map(|doc| doc.kind)
    }

    fn hit(&mut self, view: View, pos: egui::Pos2) -> Result<Option<(Kind, String)>> {
        let Some(hit) = self.context.hit_test(view.pixel(pos))? else {
            return Ok(None);
        };
        let (Some(kind), Some(id)) = (self.kind(&hit), hit.element_id) else {
            return Ok(None);
        };
        if kind == Kind::Minimap
            && id == "minimap-viewport"
            && self
                .context
                .element_box(hit.document, "minimap-expand")?
                .is_some()
        {
            if let Some(rect) = self.context.element_box(hit.document, &id)? {
                let rect = egui::Rect::from_min_max(view.point(rect.min), view.point(rect.max));
                if (pos - rect.center()).length() > rect.width().min(rect.height()) * 0.5 {
                    return Ok(None);
                }
            }
        }
        Ok(kind.owns_pointer(&id).then_some((kind, id)))
    }

    fn prepare_input(
        &mut self,
        ctx: &egui::Context,
        port: &mut RmlUiPort,
        layer: PointerLayer,
    ) -> Result<()> {
        port.native_pointer_blocked = layer != PointerLayer::Scene;
        port.scene_blocked_by_ui =
            matches!(layer, PointerLayer::MessageBox | PointerLayer::BlockedByUi);
        port.pointer_over_ui = port.message_box.visible
            || self
                .documents
                .iter()
                .any(|doc| doc.popup_position.grab_offset.is_some());
        let resized = self.last_view != View::from_egui(ctx);
        for doc in &self.documents {
            let panel = doc.kind.panel(port);
            panel.hovered = None;
            if resized || !layer.allows(doc.kind) {
                panel.clicks.clear();
                panel.form_changes.clear();
            }
            if resized {
                panel.boxes.clear();
            }
        }
        let Some(view) = self.last_view else {
            return Ok(());
        };
        if let Some(pos) = ctx.pointer_interact_pos() {
            if let Some((kind, id)) = self.hit(view, pos)? {
                port.pointer_over_ui = true;
                if !resized
                    && layer.allows(kind)
                    && ctx.pointer_latest_pos().is_some()
                    && layer.accepts(ctx, pos)
                {
                    let panel = kind.panel(port);
                    // Only skill-grid drags need all the dynamic boxes every frame.
                    // Progression tooltips can measure on hover.
                    if (kind == Kind::Minimap && id.starts_with("minimap-npc-"))
                        || (self.popup_order.contains(&kind) && !panel.boxes.contains_key(&id))
                    {
                        if let Some(doc) = self.documents.iter().find(|doc| doc.kind == kind) {
                            match self.context.element_box(doc.id, &id) {
                                Ok(Some(rect)) => {
                                    panel.boxes.insert(
                                        id.clone(),
                                        egui::Rect::from_min_max(
                                            view.point(rect.min),
                                            view.point(rect.max),
                                        ),
                                    );
                                }
                                // Native select options have hit IDs but are outside the DOM lookup tree.
                                Ok(None) | Err(rose_rmlui::Error::ElementNotFound) => {}
                                Err(error) => return Err(error.into()),
                            }
                        }
                    }
                    panel.hovered = Some(id);
                }
            }
        }
        // The current pointer can already have moved away from the press/release position.
        let buttons = ctx.input(|input| {
            input
                .events
                .iter()
                .filter_map(|event| match event {
                    egui::Event::PointerButton { pos, .. } => Some(*pos),
                    _ => None,
                })
                .collect::<Vec<_>>()
        });
        for pos in buttons {
            port.pointer_over_ui |= self.hit(view, pos)?.is_some();
        }
        Ok(())
    }

    fn raise_popup(order: &mut [Kind], kind: Kind) {
        if let Some(rank) = order.iter().position(|&id| id == kind) {
            order[rank..].rotate_left(1);
        }
    }

    fn feed_pointer(
        &mut self,
        ctx: &egui::Context,
        port: &mut RmlUiPort,
        view: View,
        layer: PointerLayer,
        menu_open: bool,
    ) -> Result<()> {
        let Some(pointer) = ctx.pointer_latest_pos() else {
            self.context.process_pointer(PointerInput::Leave)?;
            return Ok(());
        };
        for event in ctx.input(|input| input.events.clone()) {
            let response = match event {
                egui::Event::PointerMoved(pos) if layer.accepts(ctx, pos) => self
                    .context
                    .process_pointer(PointerInput::Move(view.pixel(pos)))?,
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    ..
                } if layer.accepts(ctx, pos) => {
                    self.context
                        .process_pointer(PointerInput::Move(view.pixel(pos)))?;
                    self.context.process_pointer(if pressed {
                        PointerInput::PrimaryDown
                    } else {
                        PointerInput::PrimaryUp
                    })?
                }
                egui::Event::Scroll(delta) if delta.is_finite() && layer.accepts(ctx, pointer) => {
                    self.context
                        .process_pointer(PointerInput::Move(view.pixel(pointer)))?;
                    self.context.process_pointer(PointerInput::Wheel(
                        [-delta.x / 80.0, -delta.y / 80.0].map(|d| d.clamp(-32_768.0, 32_768.0)),
                    ))?
                }
                egui::Event::PointerGone
                | egui::Event::PointerMoved(_)
                | egui::Event::PointerButton {
                    button: egui::PointerButton::Primary,
                    ..
                } => self.context.process_pointer(PointerInput::Leave)?,
                _ => continue,
            };
            if let Some((kind, id)) = response
                .activation
                .and_then(|hit| self.kind(&hit).zip(hit.element_id))
            {
                let panel = kind.panel(port);
                if layer.allows(kind)
                    && kind.reports_activation(&id)
                    && (kind.popup().is_none() || (panel.visible && !menu_open))
                {
                    panel.clicks.push(id);
                }
            }
        }
        self.context
            .process_pointer(if layer.accepts(ctx, pointer) {
                PointerInput::Move(view.pixel(pointer))
            } else {
                PointerInput::Leave
            })?;
        Ok(())
    }

    fn present<'a>(
        &mut self,
        ctx: &egui::Context,
        textures: impl Iterator<Item = &'a UiTexture>,
        port: &mut RmlUiPort,
        layer: PointerLayer,
        menu_open: bool,
    ) -> Result<()> {
        if port.message_box.visible {
            reserve_message_box_layer(ctx);
        }
        for doc in &self.documents {
            let panel = doc.kind.panel(port);
            panel.clicks.clear();
            panel.form_changes.clear();
        }
        // Don't carry a press across a backdrop change or to a different queued message.
        let modal_transition = self.presented_message_box != port.message_box_id
            || (layer == PointerLayer::Scene
                && [
                    (Kind::Settings, port.settings.visible),
                    (Kind::SystemMenu, port.system_menu.visible),
                ]
                .into_iter()
                .any(|(kind, visible)| self.visible_document(kind).is_some() != visible));
        let view = View::from_egui(ctx);
        if !menu_open {
            for doc in &self.documents {
                let panel = doc.kind.panel(port);
                let raise_requested = std::mem::take(&mut panel.raise_requested);
                if panel.visible && (raise_requested || !doc.visible) {
                    Self::raise_popup(&mut self.popup_order, doc.kind);
                }
            }
        }
        let can_feed = match layer {
            PointerLayer::Scene => !port.native_pointer_blocked,
            PointerLayer::MessageBox => true,
            PointerLayer::BlockedByUi | PointerLayer::Unavailable => false,
        };
        if let Some(view) = view.filter(|_| can_feed && !modal_transition && view == self.last_view)
        {
            if layer == PointerLayer::Scene && !menu_open {
                let press = ctx.input(|input| {
                    input.events.iter().rev().find_map(|event| match event {
                        egui::Event::PointerButton {
                            pos,
                            button: egui::PointerButton::Primary,
                            pressed: true,
                            ..
                        } => Some(*pos),
                        _ => None,
                    })
                });
                if let Some(pos) = press.filter(|&pos| layer.accepts(ctx, pos)) {
                    if let Some((kind, _)) = self.hit(view, pos)? {
                        Self::raise_popup(&mut self.popup_order, kind);
                    }
                }
            }
            self.feed_pointer(ctx, port, view, layer, menu_open)?;
            if layer == PointerLayer::Scene && !menu_open {
                for doc in self
                    .documents
                    .iter_mut()
                    .filter(|doc| doc.visible && !doc.form.is_empty())
                {
                    let panel = doc.kind.panel(port);
                    if panel.visible {
                        doc.read_form_changes(&mut self.context, panel)?;
                    }
                }
            }
        } else {
            self.context.process_pointer(PointerInput::Leave)?;
        }
        port.chat_editor_covers.clear();
        let Some(view) = view else {
            self.last_view = None;
            return Ok(());
        };
        if self.context.dimensions() != view.dimensions {
            self.context.set_dimensions(view.dimensions)?;
        }
        if self.context.dp_ratio() != view.scale {
            self.context.set_dp_ratio(view.scale)?;
        }
        self.atlases.register(&mut self.context, textures)?;
        if let Some(image) = port.minimap.map_image {
            self.atlases
                .register_atlas(&mut self.context, image.texture, image.dimensions)?;
        }
        if (port.hud.visible && port.theme == UiTheme::Modern)
            || port.menu.visible
            || port.minimap.visible
            || port.roulette.visible
        {
            self.load_chrome_textures(ctx)?;
        }
        let popup_input = layer == PointerLayer::Scene
            && !port.native_pointer_blocked
            && !menu_open
            && !port.system_menu.visible;
        let options_open = port.settings.visible;
        let theme = port.theme;
        let inventory = port
            .inventory
            .rect("inventory-window")
            .filter(|_| port.inventory.visible);
        for doc in &mut self.documents {
            let panel = doc.kind.panel(port);
            if doc.kind.popup().is_some() {
                doc.place_popup(
                    ctx,
                    panel,
                    popup_input && panel.visible && (!options_open || doc.kind == Kind::Settings),
                    self.popup_order.iter().position(|&kind| kind == doc.kind),
                    inventory,
                );
            }
            doc.synchronize(
                &mut self.context,
                panel,
                &mut self.atlases,
                view,
                menu_open,
                theme,
            )?;
        }
        let mut frame = self.render_frame()?;
        // Measure the current bar positions, not last frame's, so the resize/drag
        // that creates an overlap also fixes it before the meshes are presented.
        if self.dock_chat(view)? {
            frame = self.render_frame()?;
        }
        for doc in &mut self.documents {
            if doc.visible {
                doc.follow_end.clear();
            }
            let panel = doc.kind.panel(port);
            doc.record_boxes(&mut self.context, panel, view)?;
            if let Some(cover) = doc.kind.popup().and_then(|popup| panel.rect(popup.window)) {
                port.chat_editor_covers.push(cover);
            }
        }
        self.last_view = Some(view);
        self.presented_message_box = port.message_box_id;
        if let Some(pos) = ctx.pointer_interact_pos() {
            port.pointer_over_ui |= self.hit(view, pos)?.is_some();
        }
        let minimap_clip = port
            .minimap
            .map_image
            .filter(|image| image.circular)
            .zip(port.minimap.rect("minimap-viewport"))
            .map(|(image, rect)| (image.texture, rect));
        self.compositor.paint(
            ctx,
            view,
            frame,
            &self.atlases,
            minimap_clip,
            port.message_box.visible,
        )?;
        Ok(())
    }
}

fn message_box_layer() -> egui::LayerId {
    egui::LayerId::new(egui::Order::Foreground, egui::Id::new("rmlui_message_box"))
}

fn reserve_message_box_layer(ctx: &egui::Context) {
    let screen = ctx.screen_rect();
    let layer = message_box_layer();
    egui::Area::new(layer.id)
        .order(layer.order)
        .fixed_pos(screen.min)
        .movable(false)
        .show(ctx, |ui| {
            ui.allocate_exact_size(screen.size(), egui::Sense::click_and_drag())
        });
    ctx.move_to_top(layer);
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PointerLayer {
    Scene,
    MessageBox,
    BlockedByUi,
    Unavailable,
}

impl PointerLayer {
    fn choose(port: &RmlUiPort, pointer_available: bool, scene_blocked: bool) -> Self {
        let message_box_open = port.message_box.ready && port.message_box.visible;
        if pointer_available && message_box_open {
            Self::MessageBox
        } else if scene_blocked || message_box_open {
            Self::BlockedByUi
        } else if pointer_available {
            Self::Scene
        } else {
            Self::Unavailable
        }
    }

    fn allows(self, kind: Kind) -> bool {
        match self {
            Self::Scene => kind != Kind::MessageBox,
            Self::MessageBox => kind == Kind::MessageBox,
            Self::BlockedByUi | Self::Unavailable => false,
        }
    }

    fn accepts(self, ctx: &egui::Context, pos: egui::Pos2) -> bool {
        let layer = match self {
            Self::Scene => egui::LayerId::background(),
            Self::MessageBox => message_box_layer(),
            Self::BlockedByUi | Self::Unavailable => return false,
        };
        ctx.screen_rect().contains(pos) && ctx.layer_id_at(pos) == Some(layer)
    }
}

fn can_use_pointer(ctx: &egui::Context, window: Option<&Window>) -> bool {
    window.is_some_and(|window| window.focused && window.cursor.grab_mode == CursorGrabMode::None)
        && ctx.input(|input| input.raw.focused)
}

#[cfg(all(feature = "packed-assets", test))]
#[derive(bevy::prelude::Resource)]
struct EmbeddedTestAssets;

fn asset_reader(_world: &World) -> Result<Box<ReadAsset<'static>>> {
    #[cfg(all(feature = "packed-assets", test))]
    if _world.contains_resource::<EmbeddedTestAssets>() {
        return Ok(Box::new(Asset::read_embedded));
    }

    #[cfg(feature = "packed-assets")]
    {
        let vfs = _world
            .get_resource::<VfsResource>()
            .context("missing VfsResource for packed RmlUi assets")?
            .vfs
            .clone();
        Ok(Box::new(move |asset| asset.read_packed(&vfs)))
    }
    #[cfg(not(feature = "packed-assets"))]
    Ok(Box::new(Asset::read_embedded))
}

fn open_ui(world: &mut World) {
    let kinds = match world.resource::<State<AppState>>().get() {
        AppState::GameLogin => LOGIN_DOCUMENTS,
        AppState::GameCharacterSelect => CHARACTER_DOCUMENTS,
        AppState::Game => GAME_DOCUMENTS,
        _ => return,
    };
    match asset_reader(world).and_then(|read| Runtime::new(kinds, read)) {
        Ok(runtime) => {
            let mut port = RmlUiPort::default();
            for doc in &runtime.documents {
                doc.kind.panel(&mut port).ready = true;
            }
            world.insert_non_send_resource(runtime);
            world.insert_resource(port);
        }
        Err(error) => {
            log::warn!("RmlUi could not start; keeping the existing interface: {error:#}")
        }
    }
}

fn close_ui(world: &mut World) {
    world.remove_resource::<RmlUiPort>();
    world.remove_non_send_resource::<Runtime>();
}

fn fail(runtime: &mut Runtime, port: &mut RmlUiPort, error: anyhow::Error) {
    log::warn!("RmlUi frame failed; returning to the existing interface: {error:#}");
    *port = RmlUiPort {
        pointer_over_ui: port.pointer_over_ui,
        ..Default::default()
    };
    runtime.failed = true;
}

fn begin_frame(
    mut runtime: Option<NonSendMut<Runtime>>,
    mut port: Option<ResMut<RmlUiPort>>,
    mut egui: EguiContexts,
    window: Query<&Window, With<PrimaryWindow>>,
    windows: Res<UiStateWindows>,
    dnd: Res<UiStateDragAndDrop>,
) {
    let (Some(runtime), Some(port)) = (runtime.as_deref_mut(), port.as_deref_mut()) else {
        return;
    };
    if runtime.failed {
        port.pointer_over_ui = false;
        return;
    }
    let ctx = egui.ctx_mut();
    let layer = PointerLayer::choose(
        port,
        can_use_pointer(ctx, window.get_single().ok()),
        native_ui_blocks_rml_pointer(ctx, &windows, &dnd, port),
    );
    if let Err(error) = runtime.prepare_input(ctx, port, layer) {
        fail(runtime, port, error);
    }
}

fn present(
    mut runtime: Option<NonSendMut<Runtime>>,
    mut port: Option<ResMut<RmlUiPort>>,
    mut egui: EguiContexts,
    window: Query<&Window, With<PrimaryWindow>>,
    windows: Res<UiStateWindows>,
    dnd: Res<UiStateDragAndDrop>,
    ui: Res<UiResources>,
    config: Res<Config>,
) {
    let (Some(runtime), Some(port)) = (runtime.as_deref_mut(), port.as_deref_mut()) else {
        return;
    };
    if runtime.failed {
        return;
    }
    let ctx = egui.ctx_mut();
    port.theme = config.interface.ui_theme;
    let layer = PointerLayer::choose(
        port,
        can_use_pointer(ctx, window.get_single().ok()),
        native_ui_blocks_rml_pointer(ctx, &windows, &dnd, port) || dnd.dragged_item.is_some(),
    );
    let textures = ui
        .sprite_sheets
        .values()
        .flatten()
        .flat_map(|sheet| sheet.loaded_textures.iter());
    if let Err(error) = runtime.present(ctx, textures, port, layer, windows.menu_open) {
        fail(runtime, port, error);
    }
}

#[cfg(any(feature = "packed-assets", test))]
fn check_assets(read: &ReadAsset<'_>) -> Result<()> {
    for &(_, size, asset) in CHROME_ATLASES {
        decode_chrome_atlas(asset, size, read)?;
    }

    let mut context = create_context(read, true)?;
    for &kind in LOGIN_DOCUMENTS
        .iter()
        .chain(CHARACTER_DOCUMENTS)
        .chain(GAME_DOCUMENTS)
    {
        let doc = Document::load(&mut context, kind, read)?;
        context
            .set_class(doc.id, &doc.theme_root, "rose-classic", false)
            .with_context(|| format!("find the body of RmlUi document {kind:?}"))?;
        context.show(doc.id)?;
        context
            .update()
            .with_context(|| format!("headless RmlUi layout of {kind:?}"))?;
        // Gameplay panels may need their live content before they can render.
        if kind == Kind::Login {
            let frame = context.render().context("headless RmlUi login render")?;
            ensure!(
                !frame.batches.is_empty(),
                "RmlUi login rendered no geometry"
            );
        }
        context.close_document(doc.id)?;
    }
    Ok(())
}

/// Check the packed UI before starting the app, while no RmlUi context exists.
#[cfg(feature = "packed-assets")]
pub(crate) fn check_pack_assets(vfs: &VirtualFilesystem) -> Result<()> {
    check_assets(&|asset| asset.read_packed(vfs))
}

pub(crate) fn install(app: &mut App) {
    for state in [
        AppState::GameLogin,
        AppState::GameCharacterSelect,
        AppState::Game,
    ] {
        app.add_systems(OnEnter(state), open_ui)
            .add_systems(OnExit(state), close_ui);
    }
    app.add_systems(Update, begin_frame.in_set(UiSystemSets::UiFirst))
        .add_systems(
            Update,
            present
                .in_set(UiSystemSets::UiPresentation)
                .after(ui_exit_system),
        );
}

#[cfg(test)]
mod tests;
