use std::time::{Duration, Instant};

use bevy::{
    ecs::query::WorldQuery,
    prelude::{Entity, EventReader, Local, Query, Res, ResMut, With},
};
use bevy_egui::{egui, EguiContexts};
use rose_game_common::{
    components::{
        AbilityValues, BasicStatType, BasicStats, CharacterInfo, EffectivePlayerStats,
        ExperiencePoints, HealthPoints, Level, ManaPoints, MoveSpeed, SkillPoints, Stamina,
        StatPoints, UnionMembership, MAX_STAMINA,
    },
    messages::client::ClientMessage,
};

use crate::{
    components::{ClanMembership, PlayerCharacter},
    events::ChatboxEvent,
    resources::{GameConnection, GameData},
    ui::{rose_style, UiStateWindows},
};

use super::ui_drag_and_drop_system::ui_modal_open;

#[cfg(feature = "rmlui")]
use crate::rmlui::{Panel, RmlUiPort};

#[derive(Default)]
pub struct UiStateCharacterInfo {
    entity: Option<Entity>,
    exp_gain_paused: bool,
    requested_at: Option<Instant>,
}

impl UiStateCharacterInfo {
    fn receive_chat(&mut self, event: &ChatboxEvent) {
        let ChatboxEvent::Whisper(from, text) = event else {
            return;
        };
        if from == "SERVER" {
            self.exp_gain_paused = match text.as_str() {
                "NOEXP|Experience gain disabled." => true,
                "NOEXP|Experience gain enabled." => false,
                _ => return,
            };
            self.requested_at = None;
        }
    }

    fn waiting_for_exp_reply(&self) -> bool {
        self.requested_at
            .is_some_and(|since| since.elapsed() < Duration::from_secs(5))
    }

    fn toggle_exp(&mut self, connection: Option<&GameConnection>) {
        // /noexp toggles, not sets. Never retry automatically or predict the checkmark.
        if !self.waiting_for_exp_reply()
            && connection.is_some_and(|connection| {
                connection
                    .client_message_tx
                    .send(ClientMessage::Chat {
                        text: "/noexp".to_owned(),
                    })
                    .is_ok()
            })
        {
            self.requested_at = Some(Instant::now());
        }
    }
}

#[derive(WorldQuery)]
pub struct PlayerQuery<'w> {
    entity: Entity,
    ability_values: &'w AbilityValues,
    effective_stats: Option<&'w EffectivePlayerStats>,
    basic_stats: &'w BasicStats,
    character_info: &'w CharacterInfo,
    experience_points: &'w ExperiencePoints,
    health_points: &'w HealthPoints,
    level: &'w Level,
    mana_points: &'w ManaPoints,
    move_speed: &'w MoveSpeed,
    skill_points: &'w SkillPoints,
    stamina: &'w Stamina,
    stat_points: &'w StatPoints,
    union_membership: &'w UnionMembership,
    clan_membership: Option<&'w ClanMembership>,
}

struct StatIncrease {
    key: &'static str,
    label: &'static str,
    stat: BasicStatType,
    value: String,
    cost: Option<u32>,
}

impl StatIncrease {
    fn enabled(&self, connected: bool, points: u32) -> bool {
        connected && self.cost.is_some_and(|cost| cost <= points)
    }

    fn cost_label(&self) -> String {
        self.cost
            .map_or_else(|| "Max".into(), |cost| format!("{cost} pts"))
    }

    fn hint(&self, connected: bool, points: u32) -> &'static str {
        match self.cost {
            None => "This stat cannot be raised further.",
            Some(_) if !connected => "Not connected.",
            Some(cost) if cost > points => "Not enough stat points.",
            _ => "Increase base stat",
        }
    }

    fn request(&self, connection: Option<&GameConnection>, points: u32) {
        if let Some(connection) = connection.filter(|_| self.enabled(true, points)) {
            connection
                .client_message_tx
                .send(ClientMessage::IncreaseBasicStat {
                    basic_stat_type: self.stat,
                })
                .ok();
        }
    }
}

type StatReadout = (&'static str, &'static str, String);
type Gauge = (&'static str, &'static str, u64, u64);

struct CharacterSheet<'a> {
    name: &'a str,
    level: u32,
    job: String,
    stat_points: u32,
    overview: [StatReadout; 5],
    gauges: [Gauge; 4],
    base: [StatIncrease; 6],
    combat: [StatReadout; 11],
}

impl<'a> CharacterSheet<'a> {
    fn read(player: &'a PlayerQueryItem, game_data: &GameData) -> Self {
        let stats = player.effective_stats.copied().unwrap_or_else(|| {
            EffectivePlayerStats::from_abilities(player.ability_values, player.move_speed.speed)
        });
        let strings = &game_data.string_database;
        let calculator = &game_data.ability_value_calculator;
        let job = player.character_info.job;
        let job_name = strings.get_job_name(job);
        let union = player
            .union_membership
            .current_union
            .map_or(0, |id| id.get());
        let union_name = strings
            .union
            .get_text_string(strings.language, &format!("LUNI{union:03}"))
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map_or_else(
                || {
                    if union == 0 {
                        "None".to_owned()
                    } else {
                        format!("#{union}")
                    }
                },
                str::to_owned,
            );
        let union_points = union
            .checked_sub(1)
            .and_then(|index| player.union_membership.points.get(index))
            .map_or_else(|| "—".to_owned(), u32::to_string);
        Self {
            name: &player.character_info.name,
            level: player.level.level,
            job: if job_name.is_empty() {
                format!("Job #{job}")
            } else {
                job_name.into()
            },
            stat_points: player.stat_points.points,
            overview: [
                (
                    "clan",
                    "Clan",
                    player
                        .clan_membership
                        .map_or("None", |clan| clan.name.as_str())
                        .to_owned(),
                ),
                ("union", "Union", union_name),
                ("union-points", "Union Points", union_points),
                (
                    "stat-points",
                    "Stat Points",
                    player.stat_points.points.to_string(),
                ),
                (
                    "skill-points",
                    "Skill Points",
                    player.skill_points.points.to_string(),
                ),
            ],
            gauges: [
                (
                    "hp",
                    "HP",
                    player.health_points.hp.max(0) as u64,
                    stats.max_health.max(0) as u64,
                ),
                (
                    "mp",
                    "MP",
                    player.mana_points.mp.max(0) as u64,
                    stats.max_mana.max(0) as u64,
                ),
                (
                    "stamina",
                    "Stamina",
                    player.stamina.stamina.into(),
                    MAX_STAMINA.into(),
                ),
                (
                    "exp",
                    "EXP",
                    player.experience_points.xp,
                    calculator.calculate_levelup_require_xp(player.level.level),
                ),
            ],
            base: [
                ("str", "STR", BasicStatType::Strength, stats.strength),
                ("dex", "DEX", BasicStatType::Dexterity, stats.dexterity),
                (
                    "int",
                    "INT",
                    BasicStatType::Intelligence,
                    stats.intelligence,
                ),
                (
                    "con",
                    "CON",
                    BasicStatType::Concentration,
                    stats.concentration,
                ),
                ("cha", "CHA", BasicStatType::Charm, stats.charm),
                ("sen", "SEN", BasicStatType::Sense, stats.sense),
            ]
            .map(|(key, label, stat, total)| {
                let base = player.basic_stats.get(stat);
                StatIncrease {
                    key,
                    label,
                    stat,
                    value: if base == total {
                        base.to_string()
                    } else {
                        format!("{base} ({:+})", total - base)
                    },
                    cost: calculator.calculate_basic_stat_increase_cost(player.basic_stats, stat),
                }
            }),
            combat: [
                ("attack", "Attack", stats.attack_power.to_string()),
                ("accuracy", "Accuracy", stats.hit.to_string()),
                ("critical", "Critical", stats.critical.to_string()),
                (
                    "attack-speed",
                    "Attack Speed",
                    stats.attack_speed.to_string(),
                ),
                ("defense", "Defense", stats.defence.to_string()),
                (
                    "magic-defense",
                    "Magic Defense",
                    stats.resistance.to_string(),
                ),
                ("dodge", "Dodge", stats.avoid.to_string()),
                (
                    "move-speed",
                    "Move Speed",
                    format!("{:.1}", stats.move_speed),
                ),
                (
                    "mp-cost",
                    "MP Cost Reduction",
                    format!("{}%", stats.save_mana),
                ),
                (
                    "hp-recovery",
                    "HP Recovery Bonus",
                    stats.additional_health_recovery.to_string(),
                ),
                (
                    "mp-recovery",
                    "MP Recovery Bonus",
                    stats.additional_mana_recovery.to_string(),
                ),
            ],
        }
    }
}

#[cfg(feature = "rmlui")]
fn draw_rml_character(
    ctx: &egui::Context,
    panel: &mut Panel,
    windows: &mut UiStateWindows,
    enabled: bool,
    state: &mut UiStateCharacterInfo,
    sheet: &CharacterSheet,
    connection: Option<&GameConnection>,
) {
    let clicks = panel.take_clicks();
    let clicked = |id: &str| enabled && clicks.iter().any(|click| click == id);
    if clicked("character-close") {
        windows.character_info_open = false;
        panel.visible = false;
        return;
    }
    if clicked("character-titles") {
        windows.achievement_titles_open = !windows.achievement_titles_open;
    }
    panel.visible = true;
    panel.set_text("character-name", sheet.name);
    panel.set_text("character-level", sheet.level.to_string());
    panel.set_text("character-job", &sheet.job);
    for (key, _, value) in sheet.overview.iter().chain(&sheet.combat) {
        panel.set_text(format!("character-{key}"), value);
    }
    for (key, _, current, maximum) in sheet.gauges {
        panel.set_unsigned_meter(&format!("character-{key}"), current, maximum);
    }
    if clicked("character-exp-toggle") {
        state.toggle_exp(connection);
    }
    let waiting = state.waiting_for_exp_reply();
    panel.set_class(
        "character-exp-toggle",
        "disabled",
        connection.is_none() || waiting,
    );
    // Use the acknowledged state only, including acknowledgements while hidden.
    panel.set_class("character-exp-toggle", "checked", state.exp_gain_paused);
    panel.set_text(
        "character-exp-status",
        if waiting {
            "Waiting for confirmation…"
        } else {
            ""
        },
    );
    for stat in &sheet.base {
        let key = stat.key;
        let id = format!("character-plus-{key}");
        panel.set_text(format!("character-{key}-value"), &stat.value);
        panel.set_text(
            format!("character-{key}-cost"),
            stat.cost
                .map_or_else(|| "Max".into(), |cost| cost.to_string()),
        );
        panel.set_class(
            &id,
            "disabled",
            !stat.enabled(connection.is_some(), sheet.stat_points),
        );
        if enabled && panel.hovered_in_scroll(ctx, &id, "character-scroll") {
            egui::show_tooltip_at_pointer(ctx, egui::Id::new(&id), |ui| {
                ui.label(stat.hint(connection.is_some(), sheet.stat_points));
            });
        }
        if clicked(&id) {
            stat.request(connection, sheet.stat_points);
        }
    }
}

pub fn ui_character_info_system(
    mut egui_context: EguiContexts,
    query_player: Query<PlayerQuery, With<PlayerCharacter>>,
    mut state: Local<UiStateCharacterInfo>,
    mut windows: ResMut<UiStateWindows>,
    mut chatbox_events: EventReader<ChatboxEvent>,
    game_connection: Option<Res<GameConnection>>,
    game_data: Res<GameData>,
    #[cfg(feature = "rmlui")] mut rml_port: Option<ResMut<RmlUiPort>>,
) {
    #[cfg(feature = "rmlui")]
    let rml_port = rml_port
        .as_deref_mut()
        .filter(|port| port.character_info.ready);
    let player = query_player.get_single().ok();
    if state.entity != player.as_ref().map(|player| player.entity) {
        *state = UiStateCharacterInfo {
            entity: player.as_ref().map(|player| player.entity),
            ..Default::default()
        };
    }
    if player.is_some() {
        // Also pick up typed /noexp replies while Character is closed.
        for event in chatbox_events.iter() {
            state.receive_chat(event);
        }
    } else {
        chatbox_events.clear();
    }
    let Some(player) = player.filter(|_| windows.character_info_open) else {
        #[cfg(feature = "rmlui")]
        if let Some(port) = rml_port {
            port.character_info.visible = false;
            port.character_info.take_clicks();
        }
        return;
    };
    let connection = game_connection
        .as_deref()
        .filter(|connection| !connection.client_message_tx.is_closed());
    let sheet = CharacterSheet::read(&player, &game_data);
    let ctx = egui_context.ctx_mut();
    #[cfg(feature = "rmlui")]
    if let Some(port) = rml_port {
        let enabled = !port.native_pointer_blocked() && !ui_modal_open(ctx, &windows);
        draw_rml_character(
            ctx,
            &mut port.character_info,
            &mut windows,
            enabled,
            &mut state,
            &sheet,
            connection,
        );
        return;
    }

    let titles_enabled = !ui_modal_open(ctx, &windows);
    let mut titles_clicked = false;
    egui::Window::new("Character")
        .id(egui::Id::new("Character Info"))
        .frame(rose_style::panel())
        .open(&mut windows.character_info_open)
        .collapsible(false)
        .default_width(430.0)
        .vscroll(true)
        .show(ctx, |ui| {
            ui.heading(sheet.name);
            ui.label(format!("Level {} · {}", sheet.level, sheet.job));
            egui::Grid::new("character_overview")
                .num_columns(2)
                .show(ui, |ui| {
                    for (_, label, value) in &sheet.overview {
                        ui.label(*label);
                        ui.label(value);
                        ui.end_row();
                    }
                    for (_, label, current, max) in sheet.gauges {
                        let fraction = if max == 0 {
                            0.0
                        } else {
                            (current as f32 / max as f32).clamp(0.0, 1.0)
                        };
                        ui.label(label);
                        ui.add(
                            egui::ProgressBar::new(fraction)
                                .desired_width(200.0)
                                .text(format!("{current} / {max}")),
                        );
                        ui.end_row();
                    }
                });
            ui.horizontal_wrapped(|ui| {
                titles_clicked = ui
                    .add_enabled(titles_enabled, rose_style::button("Titles"))
                    .clicked();
                let waiting = state.waiting_for_exp_reply();
                let label = if state.exp_gain_paused {
                    "Resume EXP Gain"
                } else {
                    "Pause EXP Gain"
                };
                if ui
                    .add_enabled(connection.is_some() && !waiting, rose_style::button(label))
                    .clicked()
                {
                    state.toggle_exp(connection);
                }
                if waiting {
                    ui.weak("Waiting for confirmation…");
                }
            });

            ui.separator();
            ui.columns(2, |columns| {
                columns[0].heading("Basic Stats");
                egui::Grid::new("character_basic_stats")
                    .num_columns(4)
                    .striped(true)
                    .show(&mut columns[0], |ui| {
                        for stat in &sheet.base {
                            ui.label(stat.label);
                            ui.label(&stat.value);
                            ui.weak(stat.cost_label());
                            let hint = stat.hint(connection.is_some(), sheet.stat_points);
                            ui.push_id(stat.key, |ui| {
                                if ui
                                    .add_enabled(
                                        stat.enabled(connection.is_some(), sheet.stat_points),
                                        rose_style::button("+"),
                                    )
                                    .on_hover_text(hint)
                                    .on_disabled_hover_text(hint)
                                    .clicked()
                                {
                                    stat.request(connection, sheet.stat_points);
                                }
                            });
                            ui.end_row();
                        }
                    });
                columns[1].heading("Combat");
                egui::Grid::new("character_combat_stats")
                    .num_columns(2)
                    .striped(true)
                    .show(&mut columns[1], |ui| {
                        for (_, label, value) in &sheet.combat {
                            ui.label(*label);
                            ui.label(value);
                            ui.end_row();
                        }
                    });
            });
        });
    if titles_clicked {
        windows.achievement_titles_open = !windows.achievement_titles_open;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn noexp_sends_one_request_and_waits_for_exact_server_reply() {
        let (client_message_tx, mut receiver) = tokio::sync::mpsc::unbounded_channel();
        let connection = GameConnection {
            client_message_tx,
            server_message_rx: crossbeam_channel::never(),
        };
        let mut state = UiStateCharacterInfo::default();
        state.toggle_exp(Some(&connection));
        state.toggle_exp(Some(&connection));
        assert!(
            matches!(receiver.try_recv(), Ok(ClientMessage::Chat { text }) if text == "/noexp")
        );
        assert!(receiver.try_recv().is_err());
        let paused = "NOEXP|Experience gain disabled.";
        state.receive_chat(&ChatboxEvent::Whisper("Other Player".into(), paused.into()));
        state.receive_chat(&ChatboxEvent::Whisper(
            "SERVER".into(),
            format!("{paused} "),
        ));
        assert!(!state.exp_gain_paused);
        assert!(state.waiting_for_exp_reply());

        state.receive_chat(&ChatboxEvent::Whisper("SERVER".into(), paused.into()));
        assert!(state.exp_gain_paused);
        assert!(state.requested_at.is_none());
        state.receive_chat(&ChatboxEvent::Whisper(
            "SERVER".into(),
            "NOEXP|Experience gain enabled.".into(),
        ));
        assert!(!state.exp_gain_paused);
        assert!(receiver.try_recv().is_err());
    }
}
