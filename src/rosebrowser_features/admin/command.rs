use rose_data::{ItemReference, ItemType, NpcId, SkillId, ZoneId, MAX_STACKABLE_ITEM_QUANTITY};
use rose_data_irose::encode_item_type;
use rose_game_common::components::MAX_LEVEL;

const WORLD_UNITS_PER_MAP_UNIT: f32 = 1000.0;

pub(super) fn valid_map_coordinates(coords: [f32; 2]) -> bool {
    coords
        .into_iter()
        .all(|value| (value * WORLD_UNITS_PER_MAP_UNIT).is_finite())
}

pub(super) const MAX_SPAWN_COUNT: u16 = 50;
pub(super) const ANNOUNCEMENT_BYTES: usize = 240;
pub(super) const SUPPORT_KICK_NAME_BYTES: usize = 240;
// Only the implemented branches of the fork's add/set ability handlers.
pub(super) const ADD_STATS: &[&str] = &[
    "str",
    "dex",
    "int",
    "con",
    "cha",
    "sen",
    "bonus_point",
    "skillpoint",
    "money",
    "stamina",
    "hp",
    "mp",
    "xp",
    "union_point1",
    "union_point2",
    "union_point3",
    "union_point4",
    "union_point5",
    "union_point6",
    "union_point7",
    "union_point8",
    "union_point9",
    "union_point10",
];
pub(super) const SET_STATS: &[&str] = &[
    "str",
    "dex",
    "int",
    "con",
    "cha",
    "sen",
    "gender",
    "face",
    "hair",
    "job",
    "hp",
    "mp",
    "xp",
    "union",
    "union_point1",
    "union_point2",
    "union_point3",
    "union_point4",
    "union_point5",
    "union_point6",
    "union_point7",
    "union_point8",
    "union_point9",
    "union_point10",
];
pub(super) const BUILDS: &[&str] = &[
    "knight",
    "champion",
    "cleric",
    "mage",
    "scout",
    "raider",
    "artisan",
    "bourgeois",
];

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) struct CharacterName(String);

impl CharacterName {
    pub(super) fn parse(text: &str) -> Option<Self> {
        // Match the fork's character token shape, not its server-side word filter.
        ((4..=20).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_alphanumeric()))
            .then(|| Self(text.into()))
    }

    pub(super) fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum QueryKind {
    Players,
    SupportPlayers,
    Rates,
}

impl QueryKind {
    pub(super) fn line(self) -> &'static str {
        match self {
            Self::Players => "/players",
            Self::SupportPlayers => "/support_players",
            Self::Rates => "/rate list",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Rate {
    Xp,
    Drop,
    Money,
    Reward,
    Stamina,
    Craft,
    WorldPrice,
    ItemPrice,
    TownPrice,
}

impl Rate {
    pub(super) const ALL: [Self; 9] = [
        Self::Xp,
        Self::Drop,
        Self::Money,
        Self::Reward,
        Self::Stamina,
        Self::Craft,
        Self::WorldPrice,
        Self::ItemPrice,
        Self::TownPrice,
    ];

    pub(super) fn key(self) -> &'static str {
        match self {
            Self::Xp => "xp",
            Self::Drop => "drop",
            Self::Money => "money",
            Self::Reward => "reward",
            Self::Stamina => "stamina",
            Self::Craft => "craft",
            Self::WorldPrice => "world_price",
            Self::ItemPrice => "item_price",
            Self::TownPrice => "town_price",
        }
    }

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Xp => "Experience",
            Self::Drop => "Item drop",
            Self::Money => "Money drop",
            Self::Reward => "Reward",
            Self::Stamina => "Stamina",
            Self::Craft => "Craft",
            Self::WorldPrice => "World price",
            Self::ItemPrice => "Item price",
            Self::TownPrice => "Town price (read-only)",
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Fairy {
    On,
    Off,
    Toggle,
}

impl Fairy {
    pub(super) fn token(self) -> &'static str {
        match self {
            Self::On => "on",
            Self::Off => "off",
            Self::Toggle => "toggle",
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum PlayerAction {
    Kick,
    Ban(u16),
    TeleportTo,
    BringHere,
    Buff,
    RemoveBuffs,
    Fairy(Fairy),
    Save,
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum DamageKind {
    Normal,
    Critical,
    HitStun,
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum ClanOp {
    AddLevel,
    SetLevel,
    AddPoints,
    SetPoints,
    AddMoney,
    SetMoney,
    AddSkill,
    RemoveSkill,
}

impl ClanOp {
    pub(super) fn subcommand(self) -> &'static str {
        match self {
            Self::AddLevel => "level add",
            Self::SetLevel => "level set",
            Self::AddPoints => "points add",
            Self::SetPoints => "points set",
            Self::AddMoney => "money add",
            Self::SetMoney => "money set",
            Self::AddSkill => "skill add",
            Self::RemoveSkill => "skill remove",
        }
    }

    pub(super) fn range(self) -> std::ops::RangeInclusive<i64> {
        match self {
            Self::AddLevel => i32::MIN as i64..=i32::MAX as i64,
            Self::SetLevel => 1..=i32::MAX as i64,
            Self::SetPoints => 0..=i64::MAX,
            Self::AddSkill | Self::RemoveSkill => 1..=u16::MAX as i64,
            Self::AddPoints | Self::AddMoney | Self::SetMoney => i64::MIN..=i64::MAX,
        }
    }
}

#[derive(Clone, Copy, Default)]
pub(super) struct EquipmentOptions {
    pub(super) socket: bool,
    pub(super) gem: u16,
    pub(super) grade: u8,
    pub(super) life: Option<u16>,
}

pub(super) enum Command {
    Query(QueryKind),
    Where,
    AbilityValues,
    SkillSearchBuff,
    Search(ItemType, String),
    Item {
        item: ItemReference,
        quantity: u32,
        equipment: EquipmentOptions,
        drop: bool,
    },
    Monster {
        npc: NpcId,
        count: u16,
        distance: i32,
        team: Option<u32>,
    },
    // Coordinates use /mm units, not raw world units.
    MoveMap(ZoneId, Option<[f32; 2]>),
    Player(PlayerAction, CharacterName),
    SupportKick(String),
    SetRate(Rate, i32),
    Level(u32),
    Speed(i32),
    Damage(u32, f32, DamageKind),
    Build(&'static str, Option<u32>),
    Stat {
        set: bool,
        stat: &'static str,
        value: i32,
    },
    Skill {
        remove: bool,
        skill: SkillId,
    },
    Clan(ClanOp, i64),
    Invisible,
    Invincible,
    BuffAll,
    RemoveBuffsAll,
    SelfFairy(Fairy),
    Announce(String),
    SaveAll,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Policy {
    Read(Option<QueryKind>),
    Confirm,
}

#[derive(Debug)]
pub(super) struct Prepared {
    pub(super) text: String,
    pub(super) policy: Policy,
    pub(super) kick_prompt: Option<String>,
}

fn signed(value: impl Into<i64>) -> String {
    let value = value.into();
    // Clap's positional arguments don't enable allow_hyphen_values.
    if value < 0 {
        format!("-- {value}")
    } else {
        value.to_string()
    }
}

pub(super) fn stat_range(set: bool, stat: &str) -> std::ops::RangeInclusive<i32> {
    if set {
        match stat {
            "gender" => return 0..=1,
            "face" | "hair" => return 0..=u8::MAX as i32,
            "job" => return 0..=u16::MAX as i32,
            "union" => return 0..=10,
            "xp" => return 0..=i32::MAX,
            stat if stat.starts_with("union_point") => return 0..=i32::MAX,
            _ => {}
        }
    }
    i32::MIN..=i32::MAX
}

fn single_line(text: &str, max_bytes: usize) -> bool {
    !text.trim().is_empty()
        && text.len() <= max_bytes
        && !text
            .chars()
            .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
}

impl Command {
    pub(super) fn move_map_from_world(zone: ZoneId, coords: Option<[f32; 2]>) -> Self {
        Self::MoveMap(
            zone,
            coords.map(|coords| coords.map(|value| value / WORLD_UNITS_PER_MAP_UNIT)),
        )
    }

    pub(super) fn support_kick(name: &str) -> Option<Self> {
        single_line(name, SUPPORT_KICK_NAME_BYTES).then(|| Self::SupportKick(name.to_owned()))
    }

    pub(super) fn prepare(self) -> Result<Prepared, &'static str> {
        let kick_prompt = match &self {
            Self::SupportKick(name) => Some(format!("Kick {name}?")),
            _ => None,
        };
        let policy = match &self {
            Self::Query(kind) => Policy::Read(Some(*kind)),
            Self::Where | Self::AbilityValues | Self::SkillSearchBuff | Self::Search(..) => {
                Policy::Read(None)
            }
            _ => Policy::Confirm,
        };
        let text = match self {
            Self::Query(kind) => kind.line().into(),
            Self::Where => "/where".into(),
            Self::AbilityValues => "/ability_values".into(),
            Self::SkillSearchBuff => "/skill_search_buff".into(),
            Self::Search(item_type, query) => {
                if !single_line(&query, 96) {
                    return Err("Enter a single-line search of up to 96 bytes.");
                }
                let item_type = encode_item_type(item_type).ok_or("Unknown item type.")?;
                let query = query.trim().replace('\'', "'\\''");
                format!("/search {item_type} -- '{query}'")
            }
            Self::Item {
                item,
                quantity,
                equipment,
                drop,
            } => {
                if item.item_number == 0 {
                    return Err("Select an item from the catalog.");
                }
                let (quantity, equipment) = if item.item_type.is_stackable_item() {
                    if !(1..=MAX_STACKABLE_ITEM_QUANTITY).contains(&quantity) {
                        return Err("Quantity must fit in one stack.");
                    }
                    (quantity, EquipmentOptions::default())
                } else {
                    if equipment.grade > 9 || equipment.life.is_some_and(|life| life > 1000) {
                        return Err("Invalid equipment refine grade or condition.");
                    }
                    (1, equipment)
                };
                let item_type = encode_item_type(item.item_type).ok_or("Unknown item type.")?;
                let verb = if drop { "drop" } else { "item" };
                let mut line = format!("/{verb} {item_type} {} {quantity}", item.item_number);
                if !item.item_type.is_stackable_item() {
                    line.push_str(&format!(
                        " {} {} {}",
                        u8::from(equipment.socket),
                        equipment.gem,
                        equipment.grade
                    ));
                    if let Some(life) = equipment.life {
                        line.push_str(&format!(" {life}"));
                    }
                }
                line
            }
            Self::Monster {
                npc,
                count,
                distance,
                team,
            } => {
                if !(1..=MAX_SPAWN_COUNT).contains(&count) || distance < 0 {
                    return Err("Invalid spawn count or distance.");
                }
                let mut line = format!("/mon {} {count} {distance}", npc.get());
                if let Some(team) = team {
                    line.push_str(&format!(" {team}"));
                }
                line
            }
            Self::MoveMap(zone, None) => format!("/mm {}", zone.get()),
            Self::MoveMap(zone, Some([x, y])) => {
                if !valid_map_coordinates([x, y]) {
                    return Err("Enter two finite map coordinates.");
                }
                let separator = if x.is_sign_negative() || y.is_sign_negative() {
                    "-- "
                } else {
                    ""
                };
                format!("/mm {} {separator}{x} {y}", zone.get())
            }
            Self::Player(action, name) => {
                let name = name.as_str();
                match action {
                    PlayerAction::Kick => format!("/kick {name}"),
                    PlayerAction::Ban(0) => return Err("A ban must last at least one day."),
                    PlayerAction::Ban(days) => format!("/ban {name} {days}"),
                    PlayerAction::TeleportTo => format!("/teleport {name}"),
                    PlayerAction::BringHere => format!("/teletome {name}"),
                    PlayerAction::Buff => format!("/buff {name}"),
                    PlayerAction::RemoveBuffs => format!("/removebuffs {name}"),
                    PlayerAction::Fairy(fairy) => format!("/arua {} {name}", fairy.token()),
                    PlayerAction::Save => format!("/save {name}"),
                }
            }
            Self::SupportKick(name) => {
                if !single_line(&name, SUPPORT_KICK_NAME_BYTES) {
                    return Err("Enter an exact character name on a single line.");
                }
                let name = name.replace('\'', "'\\''");
                format!("/kick -- '{name}'")
            }
            Self::SetRate(Rate::TownPrice, _) => {
                return Err("Town price is read-only on this server.")
            }
            Self::SetRate(rate, value) => format!("/rate {} {}", rate.key(), signed(value)),
            Self::Level(level @ 1..=MAX_LEVEL) => format!("/level {level}"),
            Self::Level(_) => return Err("Level is outside the game's supported range."),
            Self::Speed(speed) if speed > 0 => format!("/speed {speed}"),
            Self::Speed(_) => return Err("Enter a positive run speed."),
            Self::Damage(amount, distance, kind) => {
                if amount == 0 || !distance.is_finite() || distance <= 0.0 {
                    return Err("Enter positive damage and a finite distance.");
                }
                let suffix = match kind {
                    DamageKind::Normal => "",
                    DamageKind::Critical => " crit",
                    DamageKind::HitStun => " hit",
                };
                format!("/damage {amount} {distance}{suffix}")
            }
            Self::Build(build, level) => {
                if !BUILDS.contains(&build)
                    || level.is_some_and(|level| !(1..=MAX_LEVEL).contains(&level))
                {
                    return Err("Select a known build and a supported level.");
                }
                match level {
                    Some(level) => format!("/build {build} {level}"),
                    None => format!("/build {build}"),
                }
            }
            Self::Stat { set, stat, value } => {
                let (verb, stats) = if set {
                    ("set", SET_STATS)
                } else {
                    ("add", ADD_STATS)
                };
                if !stats.contains(&stat) {
                    return Err("That stat is not supported by this command.");
                }
                if !stat_range(set, stat).contains(&value) {
                    return Err("Value is outside the range for that stat.");
                }
                format!("/{verb} {stat} {}", signed(value))
            }
            Self::Skill { remove, skill } => {
                let action = if remove { "remove" } else { "add" };
                format!("/skill {action} {}", skill.get())
            }
            Self::Clan(op, value) => {
                if !op.range().contains(&value) {
                    return Err("Invalid clan value for that operation.");
                }
                format!("/clan {} {}", op.subcommand(), signed(value))
            }
            Self::Invisible => "/invisible".into(),
            Self::Invincible => "/invincible".into(),
            Self::BuffAll => "/buff_all".into(),
            Self::RemoveBuffsAll => "/removebuffs_all".into(),
            Self::SelfFairy(fairy) => format!("/arua {}", fairy.token()),
            Self::Announce(text) => {
                // /ann takes the literal remainder, bypassing shellwords.
                if !single_line(&text, ANNOUNCEMENT_BYTES) {
                    return Err("Enter a single-line announcement of up to 240 bytes.");
                }
                format!("/ann {}", text.trim())
            }
            Self::SaveAll => "/save".into(),
        };
        if text.chars().count() > 256 {
            return Err("The formatted command exceeds the game chat limit.");
        }
        Ok(Prepared {
            text,
            policy,
            kick_prompt,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_use_the_fork_argument_order_and_confirmation_policy() {
        for (command, line, policy) in [
            (
                Command::Query(QueryKind::Players),
                "/players",
                Policy::Read(Some(QueryKind::Players)),
            ),
            (
                Command::Query(QueryKind::SupportPlayers),
                "/support_players",
                Policy::Read(Some(QueryKind::SupportPlayers)),
            ),
            (
                Command::Query(QueryKind::Rates),
                "/rate list",
                Policy::Read(Some(QueryKind::Rates)),
            ),
            (
                Command::MoveMap(ZoneId::new(4).unwrap(), None),
                "/mm 4",
                Policy::Confirm,
            ),
            (
                Command::move_map_from_world(ZoneId::new(4).unwrap(), Some([520_000.0, 512_300.0])),
                "/mm 4 520 512.3",
                Policy::Confirm,
            ),
            (
                Command::Monster {
                    npc: NpcId::new(42).unwrap(),
                    count: 2,
                    distance: 250,
                    team: Some(3),
                },
                "/mon 42 2 250 3",
                Policy::Confirm,
            ),
            (
                Command::Item {
                    item: ItemReference::weapon(42),
                    quantity: 3,
                    equipment: EquipmentOptions {
                        socket: true,
                        gem: 301,
                        grade: 9,
                        life: Some(1000),
                    },
                    drop: true,
                },
                "/drop 8 42 1 1 301 9 1000",
                Policy::Confirm,
            ),
            (
                Command::Item {
                    item: ItemReference::consumable(42),
                    quantity: 3,
                    equipment: EquipmentOptions::default(),
                    drop: false,
                },
                "/item 10 42 3",
                Policy::Confirm,
            ),
            (
                Command::Player(
                    PlayerAction::Fairy(Fairy::Off),
                    CharacterName::parse("Rose").unwrap(),
                ),
                "/arua off Rose",
                Policy::Confirm,
            ),
            (
                Command::Player(
                    PlayerAction::BringHere,
                    CharacterName::parse("Rose").unwrap(),
                ),
                "/teletome Rose",
                Policy::Confirm,
            ),
            (
                Command::Clan(ClanOp::AddPoints, -12),
                "/clan points add -- -12",
                Policy::Confirm,
            ),
            (
                Command::SetRate(Rate::Xp, 700),
                "/rate xp 700",
                Policy::Confirm,
            ),
            (Command::Level(30), "/level 30", Policy::Confirm),
            (
                Command::Announce("L'admin is here!".into()),
                "/ann L'admin is here!",
                Policy::Confirm,
            ),
            (
                Command::Search(ItemType::Weapon, "Rose's sword".into()),
                "/search 8 -- 'Rose'\\''s sword'",
                Policy::Read(None),
            ),
        ] {
            let prepared = command.prepare().unwrap();
            assert_eq!(prepared.text, line);
            assert_eq!(prepared.policy, policy);
        }
    }

    #[test]
    fn rejects_invalid_tokens_and_controls_instead_of_falling_back() {
        for text in ["--help", "A BCD", "Rose\n/ban", "Rose|5", "'Rose'", "Renée"] {
            assert!(CharacterName::parse(text).is_none());
        }
        for text in ["", "   ", "Rose\n/ban", "Rose\0Other"] {
            assert!(Command::support_kick(text).is_none());
        }
        assert!(Command::Announce("hi\0there".into()).prepare().is_err());
        assert!(Command::Announce("hey\n/where".into()).prepare().is_err());
        assert!(Command::Announce("🌹".repeat(61)).prepare().is_err());
        assert!(Command::SetRate(Rate::TownPrice, 100).prepare().is_err());
        assert!(
            Command::MoveMap(ZoneId::new(4).unwrap(), Some([f32::NAN, 1.0]))
                .prepare()
                .is_err()
        );
        assert!(Command::Stat {
            set: true,
            stat: "money",
            value: 100
        }
        .prepare()
        .is_err());
        assert!(Command::Stat {
            set: true,
            stat: "team",
            value: 1
        }
        .prepare()
        .is_err());
        assert!(Command::Stat {
            set: true,
            stat: "xp",
            value: -1
        }
        .prepare()
        .is_err());
        assert!(Command::Stat {
            set: false,
            stat: "level",
            value: 1
        }
        .prepare()
        .is_err());
        assert!(Command::Clan(ClanOp::AddSkill, 0).prepare().is_err());
        assert!(Command::Search(ItemType::Weapon, "'".repeat(96))
            .prepare()
            .is_err());
    }
}
