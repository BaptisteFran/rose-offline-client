use std::time::{Duration, Instant};

use bevy::{
    ecs::query::WorldQuery,
    math::Vec3Swizzles,
    prelude::{Entity, Resource, Vec2},
};
use rose_data::ZoneId;
use rose_game_common::{
    components::{
        CharacterInfo, HealthPoints, Hotbar, HotbarSlot, ItemSlot, Level, QuestState, StatPoints,
        Team, HOTBAR_NUM_PAGES, HOTBAR_PAGE_SIZE,
    },
    messages::{
        dungeon::DungeonServerMessage,
        pet::{PetMessage, PET_SLOT_COUNT},
        server::{DailyRouletteError, ServerMessage},
        ClientEntityId,
    },
};

use crate::{
    components::{ClanMembership, ClientEntity, Command, Dead, PartyInfo, Position},
    model_loader::MountState,
    ui::UiStateWindows,
};

use super::{
    catalog::{Condition, Panel, Signal},
    progress::Model,
};

#[derive(WorldQuery)]
pub(super) struct Player<'w> {
    pub entity: Entity,
    pub character: &'w CharacterInfo,
    pub level: &'w Level,
    pub position: &'w Position,
    pub health: &'w HealthPoints,
    pub command: &'w Command,
    pub client_entity: Option<&'w ClientEntity>,
    pub dead: Option<&'w Dead>,
    pub team: Option<&'w Team>,
    pub stat_points: Option<&'w StatPoints>,
    pub quests: Option<&'w QuestState>,
    pub party: Option<&'w PartyInfo>,
    pub clan: Option<&'w ClanMembership>,
    pub mount: Option<&'w MountState>,
    pub hotbar: Option<&'w Hotbar>,
}

// Positions on desktop are in centimetres; the web threshold is 2 world units.
const MOVE_DISTANCE_SQUARED: f32 = 200.0 * 200.0;
const DAMAGE_QUIET_TIME: Duration = Duration::from_secs(4);
const ACTION_QUIET_TIME: Duration = Duration::from_secs(2);

#[derive(Default)]
pub(super) struct Movement(Option<(ZoneId, Vec2)>);

impl Movement {
    pub fn reset(&mut self, zone: Option<ZoneId>, position: Vec2) {
        self.0 = zone
            .filter(|_| position.is_finite())
            .map(|zone| (zone, position));
    }

    fn sample(&mut self, zone: ZoneId, position: Vec2) -> bool {
        if !position.is_finite() {
            self.0 = None;
            return false;
        }
        if let Some((previous_zone, from)) = self.0 {
            if previous_zone == zone {
                if from.distance_squared(position) < MOVE_DISTANCE_SQUARED {
                    return false;
                }
                self.0 = Some((zone, position));
                return true;
            }
        }
        self.0 = Some((zone, position));
        false
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Binding {
    Item(ItemSlot),
    Skill(usize, usize),
}

type Bindings = [[Option<Binding>; HOTBAR_PAGE_SIZE]; HOTBAR_NUM_PAGES];

#[derive(Default)]
struct HotbarChanges(Option<Bindings>);

impl HotbarChanges {
    fn assigned(&mut self, hotbar: Option<&Hotbar>) -> bool {
        let current = hotbar.map(|hotbar| {
            hotbar.pages.each_ref().map(|page| {
                page.each_ref().map(|slot| match slot {
                    Some(HotbarSlot::Inventory(slot)) => Some(Binding::Item(*slot)),
                    Some(HotbarSlot::Skill(slot)) => Some(Binding::Skill(slot.0, slot.1)),
                    _ => None,
                })
            })
        });
        let previous = std::mem::replace(&mut self.0, current);
        current.zip(previous).is_some_and(|(current, previous)| {
            current
                .into_iter()
                .flatten()
                .zip(previous.into_iter().flatten())
                .any(|(new, old)| new.is_some() && new != old)
        })
    }
}

// A server window's own reader still receives every reply independently.
#[derive(Default)]
pub(super) struct ServerSignals {
    pub in_dungeon: bool,
    ready_check: bool,
    min_dungeon_level: Option<u32>,
    roulette_available_until: Option<Instant>,
    owns_pet: bool,
    fairy_blessed: bool,
}

impl ServerSignals {
    pub fn receive(
        &mut self,
        message: &ServerMessage,
        player: Option<ClientEntityId>,
        now: Instant,
    ) {
        match message {
            ServerMessage::Dungeon(message) => match message {
                DungeonServerMessage::List {
                    dungeons,
                    current_dungeon_id,
                    append,
                } => {
                    if !append {
                        self.min_dungeon_level = None;
                    }
                    self.min_dungeon_level = self
                        .min_dungeon_level
                        .into_iter()
                        .chain(dungeons.iter().map(|entry| u32::from(entry.min_level)))
                        .min();
                    self.in_dungeon = *current_dungeon_id != 0;
                }
                DungeonServerMessage::State { .. } => self.in_dungeon = true,
                DungeonServerMessage::Left => self.in_dungeon = false,
                DungeonServerMessage::ReadyCheck { .. } => self.ready_check = true,
                DungeonServerMessage::ReadyCheckEnd { .. } => self.ready_check = false,
                _ => {}
            },
            ServerMessage::GoddessMode { entity_id, active } if player == Some(*entity_id) => {
                self.fairy_blessed = *active;
            }
            ServerMessage::Pet(PetMessage::List { pets }) => {
                self.owns_pet = pets
                    .iter()
                    .any(|pet| usize::from(pet.slot) < PET_SLOT_COUNT);
            }
            ServerMessage::Pet(PetMessage::Update { pet })
                if usize::from(pet.slot) < PET_SLOT_COUNT =>
            {
                self.owns_pet = true;
            }
            ServerMessage::DailyRouletteStatus {
                available,
                seconds_until_reset,
                ..
            } => {
                self.roulette_available_until = available
                    .then(|| now + Duration::from_secs((*seconds_until_reset).max(1).into()));
            }
            ServerMessage::DailyRouletteResult { .. }
            | ServerMessage::DailyRouletteError {
                error: DailyRouletteError::AlreadySpun | DailyRouletteError::Closed,
                ..
            } => {
                self.roulette_available_until = None;
            }
            _ => {}
        }
    }

    pub fn ready_check(&self) -> bool {
        self.ready_check
    }

    fn dungeon_eligible(&self, level: u32) -> bool {
        self.min_dungeon_level.is_some_and(|min| level >= min)
    }
}

#[derive(Default)]
pub(super) struct Samples {
    pub server: ServerSignals,
    pub movement: Movement,
    hotbar: HotbarChanges,
    previous_hp: Option<i32>,
    combat_until: Option<Instant>,
}

impl Samples {
    pub fn combat(&self, now: Instant) -> bool {
        self.combat_until.is_some_and(|until| now < until)
    }

    pub fn sample(
        &mut self,
        model: &mut Model,
        player: &PlayerItem<'_, '_>,
        zone: Option<ZoneId>,
        hostile_monster: impl Fn(Entity) -> bool,
        selected: Option<Entity>,
        now: Instant,
    ) {
        let hp = player.health.hp;
        if self
            .previous_hp
            .replace(hp)
            .is_some_and(|previous| hp < previous)
        {
            self.combat_until = Some(now + DAMAGE_QUIET_TIME);
        }
        let assigned = self.hotbar.assigned(player.hotbar);
        let Some(zone) = zone else {
            self.movement.reset(None, Vec2::ZERO);
            return;
        };
        model.world_ready(now);
        if matches!(player.command, Command::Attack(_) | Command::CastSkill(_)) {
            let quiet_until = now + ACTION_QUIET_TIME;
            self.combat_until = Some(
                self.combat_until
                    .map_or(quiet_until, |old| old.max(quiet_until)),
            );
        }
        let level = player.level.level;
        for (signal, observed) in [
            (
                Condition::WorldMoved,
                self.movement.sample(zone, player.position.position.xy()),
            ),
            (
                Condition::StatsAvailable,
                player.stat_points.is_some_and(|stat| stat.points > 0),
            ),
            (Condition::HasClass, player.character.job > 0),
            (
                Condition::FirstJobAvailable,
                player.character.job == 0 && level >= 10,
            ),
            (
                Condition::QuestActive,
                player
                    .quests
                    .is_some_and(|q| q.active_quests.iter().any(Option::is_some)),
            ),
            (Condition::HotbarAssigned, assigned),
            (Condition::PartyJoined, player.party.is_some()),
            (Condition::ClanJoined, player.clan.is_some()),
            (Condition::PetOwned, self.server.owns_pet),
            (Condition::FairyBlessed, self.server.fairy_blessed),
            (
                Condition::MountEquipped,
                player.mount.is_some_and(|mount| mount.item_number > 0),
            ),
            (
                Condition::DungeonEligible,
                self.server.dungeon_eligible(level),
            ),
            (
                Condition::RouletteAvailable,
                self.server
                    .roulette_available_until
                    .is_some_and(|until| now < until),
            ),
            (
                Condition::CombatTarget,
                selected.is_some_and(&hostile_monster),
            ),
            (
                Condition::CombatEngaged,
                matches!(player.command, Command::Attack(attack) if hostile_monster(attack.target)),
            ),
        ] {
            if observed {
                model.observe(Signal::State(signal));
            }
        }
    }
}

// The only executable actions in the tutorial reduce to these local window flags.
// Observation is separate: e.g. opening Dungeon Finder via its usual UI can
// publish role preferences, so the guide itself does not open it.
pub(super) fn open_action(panel: Panel) -> Option<(&'static str, fn(&mut UiStateWindows))> {
    Some(match panel {
        Panel::Character => ("Character", |w| w.character_info_open = true),
        Panel::Inventory => ("Inventory", |w| w.inventory_open = true),
        Panel::QuestList => ("Quests", |w| w.quest_list_open = true),
        Panel::SkillList => ("Skills", |w| w.skill_list_open = true),
        Panel::SkillTree => ("Skill Tree", |w| w.skill_tree_open = true),
        Panel::Pet => ("Pet", |w| w.pet_open = true),
        Panel::Minimap => ("Map", |w| w.minimap_hidden = false),
        Panel::FriendList => ("Friends", |w| w.friends_open = true),
        Panel::Clan => ("Clan", |w| w.clan_open = true),
        Panel::ItemMall => ("Item Mall", |w| w.item_mall_open = true),
        Panel::Settings => ("Settings", |w| w.settings_open = true),
        Panel::EventCalendar => ("Event Calendar", |w| w.calendar_open = true),
        Panel::DailyRoulette => ("Daily Roulette", |w| w.roulette_open = true),
        _ => return None,
    })
}

#[derive(Default, Resource)]
pub struct TutorialUiState {
    pub(crate) tracked_quest_for: Option<Entity>,
}

const WINDOW_COUNT: usize = 20;
fn window_flags(w: &UiStateWindows, preview_open: bool) -> [(Panel, bool); WINDOW_COUNT] {
    let show_artisan = !w.menu_open;
    [
        (Panel::Character, w.character_info_open),
        (Panel::Inventory, w.inventory_open),
        (Panel::QuestList, w.quest_list_open),
        (Panel::SkillList, w.skill_list_open),
        (Panel::SkillTree, w.skill_tree_open),
        (Panel::Pet, w.pet_open),
        (Panel::Minimap, !w.minimap_hidden),
        (Panel::FriendList, w.friends_open),
        (Panel::Clan, w.clan_open),
        (Panel::ItemMall, w.item_mall_open),
        (Panel::Settings, w.settings_open),
        (Panel::EventCalendar, w.calendar_open),
        (Panel::DailyRoulette, w.roulette_open),
        (Panel::DungeonFinder, w.dungeon_open),
        (Panel::Bank, w.bank_open),
        (Panel::Craft, show_artisan && w.craft_open),
        (Panel::CraftShop, show_artisan && w.craft_shop_open),
        (Panel::Disassemble, show_artisan && w.disassemble_open),
        (
            Panel::InscribeScroll,
            show_artisan && w.inscribe_scroll_open,
        ),
        (Panel::CharacterPreview, preview_open),
    ]
}

#[derive(Default)]
pub(super) struct WindowChanges {
    previous: Option<[bool; WINDOW_COUNT]>,
    pub requested: Option<Panel>,
}

impl WindowChanges {
    pub fn sample(
        &mut self,
        windows: &UiStateWindows,
        preview_open: bool,
        model: &mut Model,
        joined: bool,
    ) {
        let flags = window_flags(windows, preview_open);
        let previous = self.previous.replace(flags.map(|(_, open)| open));
        let requested = self.requested.take();
        if joined {
            for (index, (panel, open)) in flags.into_iter().enumerate() {
                if open && (requested == Some(panel) || previous.is_some_and(|old| !old[index])) {
                    model.observe(Signal::Open(panel));
                }
            }
        }
    }
}

pub(super) fn blocking_windows(windows: &UiStateWindows, preview_open: bool) -> bool {
    windows.help_open
        || windows.menu_open
        || windows.exit_open
        || windows.create_clan_open
        || windows.party_options_open
        || window_flags(windows, preview_open)
            .into_iter()
            .any(|(panel, open)| panel != Panel::Minimap && open)
}

pub(super) fn desktop_goal_note(signal: Signal) -> Option<&'static str> {
    Some(match signal {
        Signal::Open(Panel::Craft) => {
            "Use a learned crafting skill or visit a player's craft shop."
        }
        Signal::Open(Panel::CraftShop) => {
            "Use Item Craft (Craft Vending) to open your Craft Shop setup."
        }
        Signal::Open(Panel::Disassemble) => {
            "Use Item Disassembly or ask an NPC who offers disassembly."
        }
        Signal::Open(Panel::InscribeScroll) => {
            "Double-click a Blank Scroll in Inventory to open Write a Buff Scroll."
        }
        Signal::Open(Panel::Refine) => {
            "This guide can’t verify the Refine Equipment window on desktop."
        }
        Signal::Open(Panel::PersonalStoreSetup) => {
            "Use the Personal Store skill. The guide can’t verify this window on desktop."
        }

        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rosebrowser_features::guide::{catalog::lessons, progress::Progress};
    use rose_game_common::components::{InventoryPageType, SkillSlot};

    #[test]
    fn movement_uses_same_zone_distance_and_rebases_after_warps_or_invalid_positions() {
        let mut sample = Movement::default();
        let zone = ZoneId::new(1).unwrap();
        let next_zone = ZoneId::new(2).unwrap();
        assert!(!sample.sample(zone, Vec2::ZERO));
        assert!(!sample.sample(zone, Vec2::new(199.0, 0.0)));
        assert!(sample.sample(zone, Vec2::new(200.0, 0.0)));
        assert!(!sample.sample(next_zone, Vec2::new(1000.0, 0.0)));
        assert!(!sample.sample(next_zone, Vec2::splat(f32::NAN)));
        assert!(!sample.sample(next_zone, Vec2::ZERO));
        sample.reset(None, Vec2::ZERO);
        assert!(
            !sample.sample(next_zone, Vec2::new(5000.0, 0.0)),
            "a same-zone warp also rebases"
        );
    }

    #[test]
    fn hotbar_assignment_is_a_new_item_or_skill_binding_not_a_refresh_or_removal() {
        let mut hotbar = Hotbar::default();
        hotbar.set_slot(0, Some(HotbarSlot::Skill(SkillSlot(0, 1))));
        let mut samples = HotbarChanges::default();
        assert!(!samples.assigned(Some(&hotbar)));
        assert!(!samples.assigned(Some(&hotbar.clone())));
        hotbar.set_slot(1, Some(HotbarSlot::Emote(1)));
        hotbar.set_slot(0, None);
        assert!(!samples.assigned(Some(&hotbar)));
        hotbar.set_slot(
            1,
            Some(HotbarSlot::Inventory(ItemSlot::Inventory(
                InventoryPageType::Consumables,
                0,
            ))),
        );
        assert!(samples.assigned(Some(&hotbar)));
        hotbar.set_slot(1, Some(HotbarSlot::Skill(SkillSlot(0, 1))));
        assert!(samples.assigned(Some(&hotbar)));
    }

    #[test]
    fn window_changes_require_a_new_visit_or_an_explicit_allowed_open() {
        let mut model = Model::new(lessons(), Progress::default());
        let mut changes = WindowChanges::default();
        let mut windows = UiStateWindows::default();
        model.start(2, false); // The minimap is already open by default.
        changes.sample(&windows, false, &mut model, true);
        changes.sample(&windows, false, &mut model, true);
        assert!(!model.active.unwrap().checked);
        let (_, open_map) = open_action(Panel::Minimap).unwrap();
        open_map(&mut windows);
        changes.requested = Some(Panel::Minimap);
        changes.sample(&windows, false, &mut model, true);
        assert!(model.active.unwrap().checked);
        assert!(!blocking_windows(&windows, false));
        assert!(blocking_windows(&windows, true));
        for window in [
            Panel::NpcChat,
            Panel::Bank,
            Panel::Trade,
            Panel::Craft,
            Panel::DungeonFinder,
            Panel::CharacterPreview,
        ] {
            assert!(open_action(window).is_none());
        }
    }

    #[test]
    fn each_artisan_window_counts_when_visible() {
        let panels: [(Panel, fn(&mut UiStateWindows)); 4] = [
            (Panel::Craft, |w| w.craft_open = true),
            (Panel::CraftShop, |w| w.craft_shop_open = true),
            (Panel::Disassemble, |w| w.disassemble_open = true),
            (Panel::InscribeScroll, |w| w.inscribe_scroll_open = true),
        ];
        for (panel, open) in panels {
            let lesson = lessons()
                .iter()
                .position(|lesson| lesson.prompt == Some(Signal::Open(panel)))
                .unwrap();
            let mut model = Model::new(lessons(), Progress::default());
            let mut changes = WindowChanges::default();
            let mut windows = UiStateWindows::default();
            model.start(lesson, false);
            changes.sample(&windows, false, &mut model, true);
            assert!(!blocking_windows(&windows, false));

            windows.menu_open = true;
            open(&mut windows);
            changes.sample(&windows, false, &mut model, true);
            assert!(!model.active.unwrap().checked);

            windows.menu_open = false;
            assert!(blocking_windows(&windows, false));
            changes.sample(&windows, false, &mut model, true);
            assert!(model.active.unwrap().checked);
        }
    }

    #[test]
    fn ready_check_and_instance_state_are_independent() {
        let now = Instant::now();
        let mut server = ServerSignals::default();
        server.receive(
            &ServerMessage::Dungeon(DungeonServerMessage::ReadyCheck {
                dungeon_id: 1,
                seconds_left: 8,
                members: vec![],
            }),
            None,
            now,
        );
        assert!(server.ready_check());
        assert!(!server.in_dungeon);
        server.receive(
            &ServerMessage::Dungeon(DungeonServerMessage::ReadyCheckEnd { success: false }),
            None,
            now,
        );
        assert!(!server.ready_check());
        server.receive(
            &ServerMessage::Dungeon(DungeonServerMessage::List {
                dungeons: vec![],
                current_dungeon_id: 1,
                append: false,
            }),
            None,
            now,
        );
        assert!(server.in_dungeon);
        assert!(!server.dungeon_eligible(50));
        server.receive(
            &ServerMessage::Dungeon(DungeonServerMessage::Left),
            None,
            now,
        );
        assert!(!server.in_dungeon);
    }

    #[test]
    fn blessings_for_other_actors_do_not_trigger_the_local_guide() {
        let now = Instant::now();
        let me = ClientEntityId(1);
        let other = ClientEntityId(2);
        let blessing = |entity_id, active| ServerMessage::GoddessMode { entity_id, active };
        let mut server = ServerSignals::default();
        server.receive(&blessing(other, true), Some(me), now);
        assert!(!server.fairy_blessed);
        server.receive(&blessing(me, true), Some(me), now);
        assert!(server.fairy_blessed);
        server.receive(&blessing(me, false), Some(me), now);
        assert!(!server.fairy_blessed);
    }
}
