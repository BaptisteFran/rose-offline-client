use bevy_egui::{egui, EguiContexts};
use rose_data::{ItemType, SkillId};
use rose_game_common::components::MAX_LEVEL;

use crate::{
    model_loader::MountAppearanceCatalog,
    resources::{GameData, UiResources},
};

use super::{
    catalogs::{ItemForm, MapAssets, MapForm, MonsterForm, ITEM_TYPES},
    command::{
        stat_range, valid_map_coordinates, CharacterName, ClanOp, Command, DamageKind, Fairy,
        PlayerAction, QueryKind, Rate, ADD_STATS, ANNOUNCEMENT_BYTES, BUILDS, SET_STATS,
        SUPPORT_KICK_NAME_BYTES,
    },
    form::{Form, Group},
    replies::Replies,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Tab {
    #[default]
    Items,
    Monsters,
    Maps,
    Players,
    Rates,
    Commands,
}

impl Tab {
    pub(super) const ALL: [(Self, &str, &str); 6] = [
        (Self::Items, "admin-panel-tab-items", "Items"),
        (Self::Monsters, "admin-panel-tab-monsters", "Monsters"),
        (Self::Maps, "admin-panel-tab-maps", "Maps"),
        (Self::Players, "admin-panel-tab-players", "Players"),
        (Self::Rates, "admin-panel-tab-rates", "Rates"),
        (Self::Commands, "admin-panel-tab-commands", "Commands"),
    ];
}

#[derive(Default)]
pub(super) struct View {
    pub(super) tab: Tab,
    items: ItemForm,
    monsters: MonsterForm,
    maps: MapForm,
    players: PlayerForm,
    rates: RateForm,
    commands: CommandForm,
    support_teleport: SupportTeleportForm,
}

pub(super) struct GameCatalogs<'a> {
    pub(super) game: &'a GameData,
    pub(super) sprites: Option<&'a UiResources>,
    pub(super) mounts: Option<&'a MountAppearanceCatalog>,
    pub(super) maps: Option<MapAssets<'a>>,
}

impl View {
    pub(super) fn draw_support(
        &mut self,
        form: &mut impl Form,
        catalogs: Option<&GameCatalogs<'_>>,
        replies: &Replies,
    ) -> Option<Command> {
        form.group(Group::Columns, |form| {
            let refresh = self.players.draw_list(
                form,
                catalogs.map(|catalogs| catalogs.game),
                replies,
                QueryKind::SupportPlayers,
            );
            let request = form.group(Group::Details, |form| {
                let teleport = self.support_teleport.draw(form);
                form.title("Players");
                form.labeled_text(
                    "support-kick-target",
                    "Exact character name",
                    &mut self.players.target,
                    SUPPORT_KICK_NAME_BYTES,
                );
                let kick = Command::support_kick(&self.players.target);
                if form.button("support-kick", "Kick player", kick.is_some()) {
                    kick
                } else {
                    teleport
                }
            });
            refresh.or(request)
        })
    }

    pub(super) fn draw(
        &mut self,
        ui: &mut egui::Ui,
        egui: &mut EguiContexts,
        catalogs: &GameCatalogs<'_>,
        replies: &Replies,
    ) -> Option<Command> {
        ui.horizontal_wrapped(|ui| {
            for (tab, _, text) in Tab::ALL {
                ui.selectable_value(&mut self.tab, tab, text);
            }
        });
        ui.separator();
        self.draw_tab(ui, egui, catalogs, replies)
    }

    pub(super) fn draw_tab(
        &mut self,
        form: &mut impl Form,
        egui: &mut EguiContexts,
        catalogs: &GameCatalogs<'_>,
        replies: &Replies,
    ) -> Option<Command> {
        match self.tab {
            Tab::Items => self
                .items
                .draw(form, catalogs.game, catalogs.sprites, catalogs.mounts),
            Tab::Monsters => self.monsters.draw(form, catalogs.game),
            Tab::Maps => self
                .maps
                .draw(form, egui, catalogs.game, catalogs.maps.as_ref()),
            Tab::Players => self.players.draw(form, catalogs.game, replies),
            Tab::Rates => self.rates.draw(form, replies),
            Tab::Commands => self.commands.draw(form),
        }
    }
}

#[derive(Default)]
struct SupportTeleportForm {
    zone: String,
    x: String,
    y: String,
}

impl SupportTeleportForm {
    fn command(&self) -> Option<Command> {
        let zone = self.zone.trim().parse().ok()?;
        let (x, y) = (self.x.trim(), self.y.trim());
        let coords = if x.is_empty() && y.is_empty() {
            None
        } else {
            let coords = [x.parse().ok()?, y.parse().ok()?];
            if !valid_map_coordinates(coords) {
                return None;
            }
            Some(coords)
        };
        Some(Command::MoveMap(zone, coords))
    }

    fn draw(&mut self, form: &mut impl Form) -> Option<Command> {
        form.title("My character");
        form.labeled_text("support-zone", "Zone ID", &mut self.zone, 32);
        form.labeled_text("support-map-x", "X (optional)", &mut self.x, 32);
        form.labeled_text("support-map-y", "Y (optional)", &mut self.y, 32);
        form.note("Leave X and Y blank to use the map start.");
        let command = self.command();
        if form.button("support-teleport-map", "Teleport to map", command.is_some()) {
            command
        } else {
            None
        }
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum PlayerColumn {
    #[default]
    Name,
    Level,
    Job,
}

#[derive(Default)]
struct PlayerSort {
    column: PlayerColumn,
    descending: bool,
}

impl PlayerSort {
    fn select(&mut self, column: PlayerColumn) {
        self.descending = if self.column == column {
            !self.descending
        } else {
            column == PlayerColumn::Level
        };
        self.column = column;
    }

    fn draw(&mut self, form: &mut impl Form) -> bool {
        use PlayerColumn::*;
        let clicked = form.group(Group::Actions, |form| {
            let mut clicked = None;
            // The bundled Ubuntu and Tahoma faces lack the up/down arrows.
            for (column, id, label, ascending, descending) in [
                (Name, "sort-name", "Name", "Name A-Z", "Name Z-A"),
                (Level, "sort-level", "Level", "Level asc.", "Level desc."),
                (Job, "sort-job", "Job", "Job A-Z", "Job Z-A"),
            ] {
                let label = if self.column != column {
                    label
                } else if self.descending {
                    descending
                } else {
                    ascending
                };
                if form.button(id, label, true) {
                    clicked = Some(column);
                }
            }
            clicked
        });
        if let Some(column) = clicked {
            self.select(column);
        }
        clicked.is_some()
    }

    fn sort(&self, rows: &mut [PlayerRow]) {
        rows.sort_unstable_by(|a, b| {
            let primary = match self.column {
                PlayerColumn::Name => a.name_key.cmp(&b.name_key),
                PlayerColumn::Level => a.level.cmp(&b.level),
                PlayerColumn::Job => a.job_key.cmp(&b.job_key),
            };
            (if self.descending {
                primary.reverse()
            } else {
                primary
            })
            .then_with(|| a.name_key.cmp(&b.name_key))
            .then_with(|| a.name.cmp(&b.name))
        });
    }
}

struct PlayerRow {
    name: String,
    name_key: String,
    level: u32,
    job_key: String,
    label: String,
}

impl PlayerRow {
    fn new(name: &str, level: u32, job: &str) -> Self {
        Self {
            name: name.into(),
            name_key: name.to_ascii_lowercase(),
            level,
            job_key: job.to_lowercase(),
            label: format!("{name} · Level {level} · {job}"),
        }
    }
}

struct PlayerForm {
    target: String,
    filter: String,
    sort: PlayerSort,
    rows: Vec<PlayerRow>,
    action: PlayerAction,
    days: u16,
}

impl Default for PlayerForm {
    fn default() -> Self {
        Self {
            target: String::new(),
            filter: String::new(),
            sort: PlayerSort::default(),
            rows: Vec::new(),
            action: PlayerAction::Kick,
            days: 1,
        }
    }
}

impl PlayerForm {
    fn draw_list(
        &mut self,
        form: &mut impl Form,
        game: Option<&GameData>,
        replies: &Replies,
        query: QueryKind,
    ) -> Option<Command> {
        form.group(Group::Catalog, |form| {
            if refresh(
                form,
                replies,
                query,
                "refresh-players",
                "Refresh connected players",
            ) {
                self.target.clear();
                self.rows.clear();
                return Some(Command::Query(query));
            }
            let snapshot = replies.players.as_ref()?;
            let counts = &snapshot.counts;
            form.title(&format!("Connected players: {}", counts.total));
            if query == QueryKind::Players {
                form.note(&format!(
                    "Distinct IPs: {} · Shared-IP sessions: {} · Unknown IP: {}",
                    counts.distinct_ips, counts.shared_ip_sessions, counts.unknown_ip_sessions
                ));
            }
            if snapshot.rows.is_empty() {
                return None;
            }
            form.text(
                "player-filter",
                "Filter by character name",
                &mut self.filter,
                usize::MAX,
            );
            let changed = self.sort.draw(form);
            let load = self.rows.is_empty();
            // Resolve labels once per manual refresh. Neither UI needs to sort every frame.
            if load {
                self.rows.extend(snapshot.rows.iter().map(|(name, player)| {
                    let job = game.map_or("", |game| game.string_database.get_job_name(player.job));
                    if job.is_empty() {
                        PlayerRow::new(name.as_str(), player.level, &format!("Job #{}", player.job))
                    } else {
                        PlayerRow::new(name.as_str(), player.level, job)
                    }
                }));
            }
            if load || changed {
                self.sort.sort(&mut self.rows);
            }
            let needle = self.filter.trim().to_ascii_lowercase();
            let rows: Vec<_> = self
                .rows
                .iter()
                .filter(|row| row.name_key.contains(&needle))
                .collect();
            if let Some(index) = form.list(
                "players",
                &rows,
                "No players match.",
                |row| self.target == row.name,
                |row| (row.name.clone(), row.label.clone()),
            ) {
                self.target.clone_from(&rows[index].name);
            }
            None
        })
    }

    fn draw(
        &mut self,
        form: &mut impl Form,
        game: &GameData,
        replies: &Replies,
    ) -> Option<Command> {
        form.group(Group::Columns, |form| {
            let refresh = self.draw_list(form, Some(game), replies, QueryKind::Players);
            let request = form.group(Group::Details, |form| {
                form.text(
                    "player-target",
                    "Exact character name",
                    &mut self.target,
                    20,
                );
                form.choose(
                    "player-action",
                    "Player action",
                    &mut self.action,
                    &[
                        (PlayerAction::Kick, "Kick player / close offline shop"),
                        (PlayerAction::Ban(0), "Ban account"),
                        (PlayerAction::TeleportTo, "Teleport to player"),
                        (PlayerAction::BringHere, "Bring player here"),
                        (PlayerAction::Buff, "Apply GM buffs"),
                        (PlayerAction::RemoveBuffs, "Remove GM buffs"),
                        (PlayerAction::Fairy(Fairy::On), "Enable Arua's Fairy"),
                        (PlayerAction::Fairy(Fairy::Off), "Disable Arua's Fairy"),
                        (PlayerAction::Save, "Save character"),
                    ],
                );
                let action = if self.action == PlayerAction::Ban(0) {
                    form.number(
                        "ban-days",
                        "Ban duration (days)",
                        &mut self.days,
                        1..=u16::MAX,
                    );
                    PlayerAction::Ban(self.days)
                } else {
                    self.action
                };
                let name = CharacterName::parse(self.target.trim());
                if form.button("review-player", "Review player action", name.is_some()) {
                    name.map(|name| Command::Player(action, name))
                } else {
                    None
                }
            });
            refresh.or(request)
        })
    }
}

struct RateForm {
    rate: Rate,
    value: i32,
}

impl Default for RateForm {
    fn default() -> Self {
        Self {
            rate: Rate::Xp,
            value: 100,
        }
    }
}

impl RateForm {
    fn draw(&mut self, form: &mut impl Form, replies: &Replies) -> Option<Command> {
        form.group(Group::Columns, |form| {
            let refresh = form.group(Group::Catalog, |form| {
                let requested = refresh(
                    form,
                    replies,
                    QueryKind::Rates,
                    "refresh-rates",
                    "Refresh world rates",
                );
                if let Some(values) = &replies.rates {
                    form.title("Last values returned by the server:");
                    form.summary(
                        "world-rates",
                        &Rate::ALL.map(|rate| (rate.label(), values[rate as usize])),
                    );
                }
                requested
            });
            let request = form.group(Group::Details, |form| {
                let editable = Rate::ALL
                    .into_iter()
                    .filter(|rate| *rate != Rate::TownPrice)
                    .map(|rate| (rate, rate.label()))
                    .collect::<Vec<_>>();
                form.choose("rate-kind", "World rate", &mut self.rate, &editable);
                form.number(
                    "rate-value",
                    "New world rate",
                    &mut self.value,
                    i32::MIN..=i32::MAX,
                );
                form.button("review-rate", "Review rate change", true)
                    .then_some(Command::SetRate(self.rate, self.value))
            });
            if refresh {
                Some(Command::Query(QueryKind::Rates))
            } else {
                request
            }
        })
    }
}

fn refresh(
    form: &mut impl Form,
    replies: &Replies,
    kind: QueryKind,
    id: &str,
    label: &str,
) -> bool {
    let waiting = replies.waiting();
    let clicked = form.button(id, label, waiting.is_none());
    if waiting == Some(kind) {
        form.note("Waiting for server…");
    }
    clicked
}

#[derive(Clone, Copy, PartialEq)]
enum Utility {
    Where,
    AbilityValues,
    Search,
    Level,
    Speed,
    Damage,
    Build,
    Add,
    Set,
    Skill,
    Clan,
    Invisible,
    Invincible,
    BuffAll,
    RemoveBuffsAll,
    Fairy,
    Announce,
    SaveAll,
    BuffSkills,
}

const UTILITIES: &[(Utility, &str)] = &[
    (Utility::Where, "/where — show position"),
    (
        Utility::AbilityValues,
        "/ability_values — show calculated stats",
    ),
    (Utility::Search, "/search — find items on the server"),
    (Utility::Level, "/level — change your level"),
    (Utility::Speed, "/speed — change your run speed"),
    (Utility::Damage, "/damage — damage nearby monsters"),
    (
        Utility::Build,
        "/build — apply a character build to yourself",
    ),
    (Utility::Add, "/add — add to your stat"),
    (Utility::Set, "/set — set your stat"),
    (Utility::Skill, "/skill — add or remove a skill"),
    (Utility::Clan, "/clan — change your clan"),
    (Utility::Invisible, "/invisible — toggle invisibility"),
    (Utility::Invincible, "/invincible — toggle invincibility"),
    (Utility::BuffAll, "/buff_all — buff nearby players"),
    (
        Utility::RemoveBuffsAll,
        "/removebuffs_all — remove buffs from nearby players",
    ),
    (Utility::Fairy, "/arua — change your Arua's Fairy"),
    (Utility::Announce, "/ann — announce to all players"),
    (Utility::SaveAll, "/save — save all connected characters"),
    (Utility::BuffSkills, "/skill_search_buff — list buff skills"),
];

struct CommandForm {
    selected: Utility,
    level: u32,
    speed: i32,
    damage: u32,
    distance: f32,
    damage_kind: DamageKind,
    build: &'static str,
    override_build_level: bool,
    build_level: u32,
    add_stat: &'static str,
    set_stat: &'static str,
    ability_value: i32,
    skill: u16,
    remove_skill: bool,
    clan: ClanOp,
    clan_value: String,
    fairy: Fairy,
    announcement: String,
    search_type: ItemType,
    search: String,
}

impl Default for CommandForm {
    fn default() -> Self {
        Self {
            selected: Utility::Where,
            level: 1,
            speed: 500,
            damage: 1,
            distance: 250.0,
            damage_kind: DamageKind::Normal,
            build: BUILDS[0],
            override_build_level: false,
            build_level: 1,
            add_stat: ADD_STATS[0],
            set_stat: SET_STATS[0],
            ability_value: 0,
            skill: 1,
            remove_skill: false,
            clan: ClanOp::AddLevel,
            clan_value: "1".into(),
            fairy: Fairy::Toggle,
            announcement: String::new(),
            search_type: ItemType::Weapon,
            search: String::new(),
        }
    }
}

impl CommandForm {
    fn draw(&mut self, form: &mut impl Form) -> Option<Command> {
        form.group(Group::Columns, |form| {
            form.group(Group::Catalog, |form| {
                form.choose("utility", "GM commands", &mut self.selected, UTILITIES);
            });
            form.group(Group::Details, |form| {
                if let Some((_, label)) = UTILITIES
                    .iter()
                    .find(|(utility, _)| *utility == self.selected)
                {
                    form.title(label);
                }
                let mut read_only = false;
                let command = match self.selected {
                    Utility::Where | Utility::AbilityValues | Utility::BuffSkills => {
                        read_only = true;
                        Some(match self.selected {
                            Utility::Where => Command::Where,
                            Utility::AbilityValues => Command::AbilityValues,
                            _ => Command::SkillSearchBuff,
                        })
                    }
                    Utility::Search => {
                        read_only = true;
                        form.choose(
                            "search-type",
                            "Item type",
                            &mut self.search_type,
                            &ITEM_TYPES,
                        );
                        form.text("search-query", "Item name contains…", &mut self.search, 96);
                        (!self.search.trim().is_empty())
                            .then(|| Command::Search(self.search_type, self.search.clone()))
                    }
                    Utility::Level => {
                        form.number("command-level", "New level", &mut self.level, 1..=MAX_LEVEL);
                        Some(Command::Level(self.level))
                    }
                    Utility::Speed => {
                        form.number("command-speed", "Run speed", &mut self.speed, 1..=i32::MAX);
                        Some(Command::Speed(self.speed))
                    }
                    Utility::Damage => {
                        form.number("command-damage", "Damage", &mut self.damage, 1..=u32::MAX);
                        form.number(
                            "command-radius",
                            "Radius (world units)",
                            &mut self.distance,
                            1.0..=f32::MAX,
                        );
                        form.choose(
                            "damage-kind",
                            "Damage kind",
                            &mut self.damage_kind,
                            &[
                                (DamageKind::Normal, "Normal"),
                                (DamageKind::Critical, "Critical"),
                                (DamageKind::HitStun, "Hit stun"),
                            ],
                        );
                        Some(Command::Damage(
                            self.damage,
                            self.distance,
                            self.damage_kind,
                        ))
                    }
                    Utility::Build => {
                        choose_tokens(
                            form,
                            "build-kind",
                            "Character build",
                            &mut self.build,
                            BUILDS,
                        );
                        form.check(
                            "build-override-level",
                            "Specify a level (otherwise use current level)",
                            &mut self.override_build_level,
                        );
                        if self.override_build_level {
                            form.number(
                                "build-level",
                                "Build level",
                                &mut self.build_level,
                                1..=MAX_LEVEL,
                            );
                        }
                        Some(Command::Build(
                            self.build,
                            self.override_build_level.then_some(self.build_level),
                        ))
                    }
                    Utility::Add | Utility::Set => {
                        let set = self.selected == Utility::Set;
                        let stat = if set {
                            choose_tokens(
                                form,
                                "stat-set",
                                "Stat to set",
                                &mut self.set_stat,
                                SET_STATS,
                            );
                            self.set_stat
                        } else {
                            choose_tokens(
                                form,
                                "stat-add",
                                "Stat to add",
                                &mut self.add_stat,
                                ADD_STATS,
                            );
                            self.add_stat
                        };
                        form.number(
                            "stat-value",
                            "Value",
                            &mut self.ability_value,
                            stat_range(set, stat),
                        );
                        Some(Command::Stat {
                            set,
                            stat,
                            value: self.ability_value,
                        })
                    }
                    Utility::Skill => {
                        form.check(
                            "skill-remove",
                            "Remove instead of add",
                            &mut self.remove_skill,
                        );
                        form.number("skill-id", "Skill ID", &mut self.skill, 1..=u16::MAX);
                        SkillId::new(self.skill).map(|skill| Command::Skill {
                            remove: self.remove_skill,
                            skill,
                        })
                    }
                    Utility::Clan => {
                        form.choose(
                            "clan-action",
                            "Clan action",
                            &mut self.clan,
                            &[
                                (ClanOp::AddLevel, "Add levels"),
                                (ClanOp::SetLevel, "Set level"),
                                (ClanOp::AddPoints, "Add points"),
                                (ClanOp::SetPoints, "Set points"),
                                (ClanOp::AddMoney, "Add money"),
                                (ClanOp::SetMoney, "Set money"),
                                (ClanOp::AddSkill, "Add skill"),
                                (ClanOp::RemoveSkill, "Remove skill"),
                            ],
                        );
                        form.text("clan-value", "Value or skill ID", &mut self.clan_value, 20);
                        self.clan_value
                            .trim()
                            .parse::<i64>()
                            .ok()
                            .filter(|value| self.clan.range().contains(value))
                            .map(|value| Command::Clan(self.clan, value))
                    }
                    Utility::Invisible => Some(Command::Invisible),
                    Utility::Invincible => Some(Command::Invincible),
                    Utility::BuffAll => Some(Command::BuffAll),
                    Utility::RemoveBuffsAll => Some(Command::RemoveBuffsAll),
                    Utility::Fairy => {
                        form.choose(
                            "fairy-mode",
                            "Arua’s Fairy mode",
                            &mut self.fairy,
                            &[
                                (Fairy::Toggle, "Toggle"),
                                (Fairy::On, "Enable"),
                                (Fairy::Off, "Disable"),
                            ],
                        );
                        Some(Command::SelfFairy(self.fairy))
                    }
                    Utility::Announce => {
                        form.text(
                            "announcement",
                            "Message to all players",
                            &mut self.announcement,
                            ANNOUNCEMENT_BYTES,
                        );
                        (!self.announcement.trim().is_empty())
                            .then(|| Command::Announce(self.announcement.clone()))
                    }
                    Utility::SaveAll => Some(Command::SaveAll),
                };
                let label = if read_only {
                    form.note("Results appear in game chat.");
                    "Send command"
                } else {
                    "Review command"
                };
                if form.button("execute-command", label, command.is_some()) {
                    command
                } else {
                    None
                }
            })
        })
    }
}

fn choose_tokens(
    form: &mut impl Form,
    id: &'static str,
    label: &str,
    value: &mut &'static str,
    tokens: &[&'static str],
) {
    let choices: Vec<_> = tokens.iter().copied().map(|token| (token, token)).collect();
    form.choose(id, label, value, &choices);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn admin_egui_sorts_and_filters_the_current_reply_locally() {
        let mut replies = Replies::default();
        replies.start(QueryKind::Players, std::time::Instant::now());
        for text in [
            "Success: /players",
            "PLAYER_COUNT|2|2|0|0",
            "PLAYER|Beta|100|111",
            "PLAYER|alpha|9|211",
        ] {
            replies.receive(&crate::events::ChatboxEvent::Whisper(
                "SERVER".into(),
                text.into(),
            ));
        }
        let ctx = egui::Context::default();
        let frame = |players: &mut PlayerForm, events| {
            ctx.run(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        assert!(players
                            .draw_list(ui, None, &replies, QueryKind::Players)
                            .is_none());
                    });
                },
            )
        };
        let mut players = PlayerForm::default();
        let output = frame(&mut players, vec![]);
        let pos = output
            .shapes
            .iter()
            .find_map(|shape| match &shape.1 {
                egui::Shape::Text(text) if text.galley.text() == "Level" => {
                    Some(text.visual_bounding_rect().center())
                }
                _ => None,
            })
            .unwrap();
        let click = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        assert_eq!(players.rows[0].name, "alpha");
        frame(
            &mut players,
            vec![egui::Event::PointerMoved(pos), click(true), click(false)],
        );
        assert_eq!(players.rows[0].name, "Beta");
        players.filter = "ALP".into();
        let output = frame(&mut players, vec![]);
        let shows = |prefix: &str| {
            output.shapes.iter().any(|shape| match &shape.1 {
                egui::Shape::Text(text) => text.galley.text().starts_with(prefix),
                _ => false,
            })
        };
        assert!(shows("Level desc."));
        assert!(shows("alpha · Level 9 · Job #211"));
        assert!(!shows("Beta"));
    }

    #[test]
    fn player_sort_uses_numeric_levels_displayed_jobs_and_name_ties() {
        use PlayerColumn::*;
        let mut rows = [
            PlayerRow::new("Zoey", 9, "Knight"),
            PlayerRow::new("arthur", 100, "mage"),
            PlayerRow::new("Blake", 100, "Knight"),
        ];
        let mut sort = PlayerSort::default();
        for (click, expected) in [
            (None, ["arthur", "Blake", "Zoey"]),
            (Some(Name), ["Zoey", "Blake", "arthur"]),
            (Some(Level), ["arthur", "Blake", "Zoey"]),
            (Some(Level), ["Zoey", "arthur", "Blake"]),
            (Some(Job), ["Blake", "Zoey", "arthur"]),
            (Some(Job), ["arthur", "Blake", "Zoey"]),
            (Some(Name), ["arthur", "Blake", "Zoey"]),
        ] {
            if let Some(column) = click {
                sort.select(column);
            }
            sort.sort(&mut rows);
            assert_eq!(rows.each_ref().map(|row| row.name.as_str()), expected);
        }
    }

    #[test]
    fn support_teleport_form_validates_zone_and_paired_map_coordinates() {
        let form = |zone: &str, x: &str, y: &str| SupportTeleportForm {
            zone: zone.into(),
            x: x.into(),
            y: y.into(),
        };
        for (zone, x, y, expected) in [
            ("2", "", "  ", "/mm 2"),
            ("2", "520.5", "512", "/mm 2 520.5 512"),
            ("2", "0", "-12.5", "/mm 2 -- 0 -12.5"),
        ] {
            assert_eq!(
                form(zone, x, y).command().unwrap().prepare().unwrap().text,
                expected
            );
        }
        for (zone, x, y) in [
            ("", "", ""),
            ("0", "", ""),
            ("65536", "", ""),
            ("2", "520", ""),
            ("2", "", "512"),
            ("2", "NaN", "512"),
            ("2", "520", "3.4e38"),
        ] {
            assert!(form(zone, x, y).command().is_none());
        }
    }
}
