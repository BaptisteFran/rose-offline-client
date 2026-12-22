use bevy::{
    ecs::{query::WorldQuery, system::SystemParam},
    prelude::{
        Commands, Entity, EventReader, EventWriter, Local, Query, Res, ResMut, Time, With, World,
    },
};
use bevy_egui::{egui, EguiContexts};
use rose_data::EffectFileId;
use rose_game_common::{
    components::{
        AbilityValues, CharacterInfo, CharacterUniqueId, EffectivePlayerStats, HealthPoints,
        StatusEffects,
    },
    messages::{
        client::ClientMessage,
        server::{PartyMemberInfo, ServerMessage},
        ClientEntityId, PartyRejectInviteReason,
    },
};

use crate::{
    components::{ClientEntity, ClientEntityName, PartyInfo, PartyOwner, PlayerCharacter},
    events::{ChatboxEvent, MessageBoxEvent, PartyEvent, SpawnEffectData, SpawnEffectEvent},
    resources::{ClientEntityList, GameConnection, GameData, SelectedTarget, UiResources},
    rosebrowser_features::RoseBrowserEvent,
    ui::{rose_style, UiStateWindows},
};

use super::{
    ui_party_option_system::{PartyOptionsPreferences, PartyRulesUi},
    ui_status_effects_system::draw_status_effect_tray,
};

const BONUS_REQUIREMENTS: &str = "Requires party members from at least 2 different IP addresses, with no more than 2 on the same one. Experience is still shared.";
const PARTY_LEVEL_UP_EFFECT: u16 = 297;

type PromptAction = Box<dyn FnOnce(&mut Commands) + Send + Sync>;

pub(super) fn game_prompt_action(
    connection: &GameConnection,
    resolve: impl FnOnce(&World) -> Option<ClientMessage> + Send + Sync + 'static,
) -> PromptAction {
    let original_connection = connection.client_message_tx.downgrade();
    Box::new(move |commands| {
        commands.add(move |world: &mut World| {
            let Some(connection) = world.get_resource::<GameConnection>() else {
                return;
            };
            if !original_connection
                .upgrade()
                .is_some_and(|tx| tx.same_channel(&connection.client_message_tx))
            {
                return;
            }
            if let Some(message) = resolve(world) {
                connection.client_message_tx.send(message).ok();
            }
        });
    })
}

pub(super) fn confirm_game_action(
    prompts: &mut EventWriter<MessageBoxEvent>,
    connection: &GameConnection,
    message: String,
    resolve: impl FnOnce(&World) -> Option<ClientMessage> + Send + Sync + 'static,
) {
    prompts.send(MessageBoxEvent::Show {
        message,
        modal: true,
        ok: Some(game_prompt_action(connection, resolve)),
        cancel: Some(Box::new(|_| {})),
    });
}

#[derive(WorldQuery)]
pub struct PartyMemberQuery<'w> {
    info: &'w CharacterInfo,
    abilities: &'w AbilityValues,
    effective_stats: Option<&'w EffectivePlayerStats>,
    health: &'w HealthPoints,
    effects: Option<&'w StatusEffects>,
}

struct PartyProgress {
    level: i32,
    xp: i64,
    bonus: Option<bool>,
}

impl Default for PartyProgress {
    fn default() -> Self {
        Self {
            level: 1,
            xp: 0,
            bonus: None,
        }
    }
}

fn party_xp_ceiling(level: i32) -> i64 {
    let level = i64::from(level.clamp(1, 50));
    ((level + 7) * (level + 10) * 5) + 200
}

#[derive(Default)]
pub struct UiStatePartySystem {
    player: Option<Entity>,
    selected_member: Option<CharacterUniqueId>,
    progress: PartyProgress,
    rules: PartyRulesUi,
}

#[derive(SystemParam)]
pub struct PartyFeedback<'w> {
    chat: EventWriter<'w, ChatboxEvent>,
    prompts: EventWriter<'w, MessageBoxEvent>,
    effects: EventWriter<'w, SpawnEffectEvent>,
}

#[derive(Clone, Copy)]
enum PartyAction {
    Leave,
    GiveLead(CharacterUniqueId),
    Kick(CharacterUniqueId),
}

pub fn ui_party_system(
    mut state: Local<UiStatePartySystem>,
    mut windows: ResMut<UiStateWindows>,
    mut preferences: PartyOptionsPreferences,
    mut egui: EguiContexts,
    player: Query<(Entity, &CharacterInfo, Option<&PartyInfo>), With<PlayerCharacter>>,
    nearby: Query<PartyMemberQuery>,
    invite_sources: Query<(&ClientEntity, &ClientEntityName)>,
    mut invites: EventReader<PartyEvent>,
    mut updates: EventReader<RoseBrowserEvent>,
    mut feedback: PartyFeedback,
    connection: Option<Res<GameConnection>>,
    entities: Res<ClientEntityList>,
    mut selected_target: ResMut<SelectedTarget>,
    game_data: Res<GameData>,
    ui_resources: Res<UiResources>,
    time: Res<Time>,
) {
    let player = player.get_single().ok();
    let player_entity = player.map(|(entity, ..)| entity);
    let has_party = player.is_some_and(|(_, _, party)| party.is_some());
    let party_changed = windows.party_open != has_party;
    if state.player != player_entity || party_changed {
        *state = UiStatePartySystem {
            player: player_entity,
            ..Default::default()
        };
        windows.party_options_open = false;
    }
    windows.party_open = has_party;

    let connection = connection
        .as_deref()
        .filter(|connection| !connection.client_message_tx.is_closed());
    for event in invites.iter() {
        let (source, create) = match *event {
            PartyEvent::InvitedCreate(source) => (source, true),
            PartyEvent::InvitedJoin(source) => (source, false),
            PartyEvent::Created | PartyEvent::Joined | PartyEvent::Deleted => {
                state.progress = PartyProgress::default();
                state.selected_member = None;
                state.rules = PartyRulesUi::default();
                windows.party_options_open = false;
                continue;
            }
        };
        if let (Some(player), Some(connection), Ok((client_entity, name))) =
            (player_entity, connection, invite_sources.get(source))
        {
            party_invitation(
                player,
                source,
                client_entity.id,
                name.as_str(),
                create,
                has_party,
                connection,
                &mut feedback.prompts,
            );
        }
    }

    let party_updates = updates.iter();
    let Some((player_entity, me, Some(party))) = player else {
        // Do not carry events from a previous party into the next one.
        party_updates.for_each(drop);
        return;
    };
    let visible_entity = |member: &PartyMemberInfo| {
        let entity = listed_entity(&entities, member.get_client_entity_id()?)?;
        let character = nearby.get(entity).ok()?;
        (character.info.unique_id == member.get_character_id()).then_some(entity)
    };

    for RoseBrowserEvent(message) in party_updates {
        match *message {
            ServerMessage::PartyUpdateLevelXp {
                level,
                xp,
                is_level_up,
            } => {
                state.progress.level = level;
                state.progress.xp = xp;
                if is_level_up {
                    feedback
                        .chat
                        .send(ChatboxEvent::System(format!("Party is now level {level}!")));
                    if let Some(effect) = EffectFileId::new(PARTY_LEVEL_UP_EFFECT) {
                        for entity in std::iter::once(player_entity).chain(
                            party
                                .members
                                .iter()
                                .filter(|member| member.get_character_id() != me.unique_id)
                                .filter_map(visible_entity),
                        ) {
                            feedback.effects.send(SpawnEffectEvent::OnEntity(
                                entity,
                                None,
                                SpawnEffectData::with_file_id(effect),
                            ));
                        }
                    }
                }
            }
            ServerMessage::PartyXpBonus { active } => {
                let previous = state.progress.bonus.replace(active);
                if previous != Some(active) && (previous.is_some() || !active) {
                    feedback.chat.send(ChatboxEvent::System(if active {
                        "Party XP bonus is now active.".into()
                    } else {
                        format!("Party XP bonus is inactive. {BONUS_REQUIREMENTS}")
                    }));
                }
            }
            _ => {}
        }
    }

    let owner = owner_id(party, me.unique_id);
    let is_owner = matches!(party.owner, PartyOwner::Player);
    let ctx = egui.ctx_mut();
    let start_position = ctx.input(|input| {
        let screen = input.screen_rect();
        egui::pos2(screen.right() - 50.0, screen.center().y)
    });
    let window = egui::Window::new("Party")
        .id(egui::Id::new("rose_party"))
        .pivot(egui::Align2::RIGHT_CENTER)
        .default_pos(start_position)
        .frame(rose_style::panel())
        .default_size([260.0, 245.0])
        .min_width(220.0)
        .min_height(150.0)
        .show(ctx, |ui| {
            draw_progress(ui, &state.progress);
            ui.separator();
            let footer = if windows.party_options_open {
                145.0
            } else {
                42.0
            };
            egui::ScrollArea::vertical()
                .max_height((ui.available_height() - footer).max(64.0))
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    for member in party
                        .members
                        .iter()
                        .filter(|member| member.get_character_id() != me.unique_id)
                    {
                        let id = member.get_character_id();
                        let entity = visible_entity(member);
                        let nearby = entity.and_then(|entity| nearby.get(entity).ok());
                        let selected = state.selected_member == Some(id)
                            || entity
                                .is_some_and(|entity| selected_target.selected == Some(entity));
                        ui.push_id(id, |ui| {
                            let label = member_label(
                                member.get_name(),
                                owner == Some(id),
                                member.get_client_entity_id().is_some(),
                            );
                            if ui.selectable_label(selected, label).clicked() {
                                state.selected_member = Some(id);
                                // Dead characters are valid targets for resurrection.
                                if let Some(entity) = entity {
                                    selected_target.selected = Some(entity);
                                }
                            }
                            if let Some(local) = &nearby {
                                draw_hp(ui, local.health.hp, local.abilities.get_max_health());
                            } else if let PartyMemberInfo::Online(info) = member {
                                draw_hp(ui, info.health_points.hp, info.max_health);
                            }
                            if let Some(effects) = nearby.and_then(|local| local.effects) {
                                draw_status_effect_tray(
                                    ui,
                                    effects,
                                    &game_data,
                                    &ui_resources,
                                    &time,
                                    true,
                                );
                            } else if let PartyMemberInfo::Online(info) = member {
                                let effects = StatusEffects {
                                    active: info.status_effects.clone(),
                                    ..Default::default()
                                };
                                draw_status_effect_tray(
                                    ui,
                                    &effects,
                                    &game_data,
                                    &ui_resources,
                                    &time,
                                    true,
                                );
                            }
                        });
                    }
                    if ui
                        .selectable_label(
                            selected_target.selected == Some(player_entity),
                            member_label(&me.name, is_owner, true),
                        )
                        .clicked()
                    {
                        selected_target.selected = Some(player_entity);
                        state.selected_member = None;
                    }
                    if let Ok(local) = nearby.get(player_entity) {
                        let max_hp = local.effective_stats.map_or_else(
                            || local.abilities.get_max_health(),
                            |stats| stats.max_health,
                        );
                        draw_hp(ui, local.health.hp, max_hp);
                        if let Some(effects) = local.effects {
                            draw_status_effect_tray(
                                ui,
                                effects,
                                &game_data,
                                &ui_resources,
                                &time,
                                true,
                            );
                        }
                    }
                });
            ui.separator();
            let mut action = None;
            ui.horizontal_wrapped(|ui| {
                if ui
                    .add_enabled(connection.is_some(), rose_style::button("Leave"))
                    .clicked()
                {
                    action = Some(PartyAction::Leave);
                }
                let give_lead = ui.add_enabled(
                    is_owner && connection.is_some(),
                    rose_style::button("Give Lead"),
                );
                if give_lead
                    .on_disabled_hover_text("Only the party leader can give leadership.")
                    .clicked()
                {
                    let target = selected_target
                        .selected
                        .and_then(|target| {
                            party
                                .members
                                .iter()
                                .find(|member| visible_entity(member) == Some(target))
                        })
                        .filter(|member| member.get_character_id() != me.unique_id);
                    if let Some(target) = target {
                        action = Some(PartyAction::GiveLead(target.get_character_id()));
                    } else {
                        feedback.chat.send(ChatboxEvent::System(
                            "Select another visible party member to give leadership to.".into(),
                        ));
                    }
                }
                if ui.add(rose_style::button("Options")).clicked() {
                    windows.party_options_open = !windows.party_options_open;
                }
                if let Some(member) = is_owner
                    .then_some(state.selected_member)
                    .flatten()
                    .and_then(|id| {
                        party
                            .members
                            .iter()
                            .find(|member| member.get_character_id() == id && id != me.unique_id)
                    })
                {
                    if ui
                        .add_enabled(connection.is_some(), rose_style::button("Kick"))
                        .on_hover_text(format!("Kick {}", member.get_name()))
                        .clicked()
                    {
                        action = Some(PartyAction::Kick(member.get_character_id()));
                    }
                }
            });
            if windows.party_options_open {
                state.rules.draw(ui, party, connection, &mut preferences);
            }
            action
        });
    if let Some(window) = window {
        match window.inner {
            None => windows.party_options_open = false,
            Some(Some(action)) => {
                if let Some(connection) = connection {
                    confirm_party_action(
                        action,
                        player_entity,
                        me.unique_id,
                        party,
                        connection,
                        &mut feedback.prompts,
                    );
                }
            }
            _ => {}
        }
    }
}

fn member_label(name: &str, leader: bool, online: bool) -> String {
    let role = if leader { " (Leader)" } else { "" };
    let presence = if online { "" } else { " (Offline)" };
    format!("{name}{role}{presence}")
}

fn draw_hp(ui: &mut egui::Ui, hp: i32, max_hp: i32) {
    if max_hp > 0 {
        let hp = hp.clamp(0, max_hp);
        ui.add(egui::ProgressBar::new(hp as f32 / max_hp as f32).fill(egui::Color32::DARK_RED))
            .on_hover_text(format!("{hp} / {max_hp} HP"));
    }
}

fn draw_progress(ui: &mut egui::Ui, progress: &PartyProgress) {
    ui.horizontal(|ui| {
        ui.strong(format!("Level: {}", progress.level));
        if let Some(active) = progress.bonus {
            let label = if active { "Party XP bonus: active" } else { "Party XP bonus: inactive" };
            let color = if active { egui::Color32::LIGHT_GREEN } else { ui.visuals().weak_text_color() };
            ui.colored_label(color, "XP+").on_hover_ui(|ui| {
                ui.strong(label);
                if active {
                    let bonus_percent = progress.level.clamp(0, 50) * 2;
                    ui.label(format!("Shared experience is increased by {bonus_percent}% (+2% per party level, up to +100%)."));
                } else {
                    ui.label(BONUS_REQUIREMENTS);
                }
            });
        }
        let ceiling = party_xp_ceiling(progress.level);
        ui.add(egui::ProgressBar::new((progress.xp as f32 / ceiling as f32).clamp(0.0, 1.0)).show_percentage())
            .on_hover_text(format!("{} / {ceiling} party XP", progress.xp));
    });
}

fn listed_entity(entities: &ClientEntityList, id: ClientEntityId) -> Option<Entity> {
    entities.client_entities.get(id.0).copied().flatten()
}

fn owner_id(party: &PartyInfo, player: CharacterUniqueId) -> Option<CharacterUniqueId> {
    match party.owner {
        PartyOwner::Player => Some(player),
        PartyOwner::Character(id) => Some(id),
        PartyOwner::Unknown => None,
    }
}

fn confirm_party_action(
    action: PartyAction,
    player: Entity,
    player_id: CharacterUniqueId,
    party: &PartyInfo,
    connection: &GameConnection,
    prompts: &mut EventWriter<MessageBoxEvent>,
) {
    let original_owner = owner_id(party, player_id);
    let find_member = move |party: &PartyInfo, id| {
        party
            .members
            .iter()
            .position(|m| m.get_character_id() == id)
    };
    let question = match action {
        PartyAction::Leave => "Are you sure you want to leave the party?".into(),
        PartyAction::GiveLead(id) | PartyAction::Kick(id) => {
            let Some(index) = find_member(party, id) else {
                return;
            };
            let name = party.members[index].get_name();
            match action {
                PartyAction::GiveLead(_) => format!("Give party leadership to {name}?"),
                _ => format!("Kick {name} from the party?"),
            }
        }
    };
    confirm_game_action(prompts, connection, question, move |world| {
        let party = world.get::<PartyInfo>(player)?;
        if owner_id(party, player_id) != original_owner {
            return None;
        }
        match action {
            PartyAction::Leave => Some(ClientMessage::PartyLeave),
            PartyAction::GiveLead(id) | PartyAction::Kick(id)
                if id != player_id && matches!(party.owner, PartyOwner::Player) =>
            {
                let member = &party.members[find_member(party, id)?];
                if matches!(action, PartyAction::Kick(_)) {
                    return Some(ClientMessage::PartyKick { character_id: id });
                }
                let client_id = member.get_client_entity_id()?;
                let entity = listed_entity(world.get_resource::<ClientEntityList>()?, client_id)?;
                let character = world.get::<CharacterInfo>(entity)?;
                (character.unique_id == id).then_some(ClientMessage::PartyChangeOwner {
                    new_owner_entity_id: client_id,
                })
            }
            _ => None,
        }
    });
}

fn party_invitation(
    player: Entity,
    source: Entity,
    source_id: ClientEntityId,
    name: &str,
    create: bool,
    has_party: bool,
    connection: &GameConnection,
    prompts: &mut EventWriter<MessageBoxEvent>,
) {
    let reject = ClientMessage::PartyRejectInvite {
        reason: PartyRejectInviteReason::Reject,
        owner_entity_id: source_id,
    };
    if has_party {
        connection.client_message_tx.send(reject).ok();
        return;
    }
    let same_inviter = move |world: &World| {
        world.get::<PlayerCharacter>(player).is_some()
            && world
                .get::<ClientEntity>(source)
                .is_some_and(|entity| entity.id == source_id)
    };
    prompts.send(MessageBoxEvent::Show {
        message: format!(
            "{name} invited you to {} a party.",
            if create { "create" } else { "join" }
        ),
        modal: true,
        ok: Some(game_prompt_action(connection, move |world| {
            if !same_inviter(world) {
                return None;
            }
            Some(if world.get::<PartyInfo>(player).is_some() {
                ClientMessage::PartyRejectInvite {
                    reason: PartyRejectInviteReason::Reject,
                    owner_entity_id: source_id,
                }
            } else if create {
                ClientMessage::PartyAcceptCreateInvite {
                    owner_entity_id: source_id,
                }
            } else {
                ClientMessage::PartyAcceptJoinInvite {
                    owner_entity_id: source_id,
                }
            })
        })),
        cancel: Some(game_prompt_action(connection, move |world| {
            same_inviter(world).then_some(reject)
        })),
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::ecs::system::CommandQueue;

    #[test]
    fn party_progress_uses_web_thresholds() {
        assert_eq!(party_xp_ceiling(1), 640);
        assert_eq!(party_xp_ceiling(50), 17_300);
        assert_eq!(PartyProgress::default().bonus, None);
    }

    #[test]
    fn stale_confirmation_cannot_send_on_a_replacement_connection() {
        let mut world = World::new();
        let new_connection = || {
            let (client_message_tx, receiver) = tokio::sync::mpsc::unbounded_channel();
            let (_, server_message_rx) = crossbeam_channel::unbounded();
            (
                GameConnection {
                    client_message_tx,
                    server_message_rx,
                },
                receiver,
            )
        };
        let (connection, mut receiver) = new_connection();
        let action = game_prompt_action(&connection, |_| Some(ClientMessage::PartyLeave));
        world.insert_resource(connection);
        let mut queue = CommandQueue::default();
        action(&mut Commands::new(&mut queue, &world));
        queue.apply(&mut world);
        assert!(matches!(receiver.try_recv(), Ok(ClientMessage::PartyLeave)));

        let action = game_prompt_action(world.resource::<GameConnection>(), |_| {
            Some(ClientMessage::PartyLeave)
        });
        let (replacement, mut replacement_receiver) = new_connection();
        world.insert_resource(replacement);
        action(&mut Commands::new(&mut queue, &world));
        queue.apply(&mut world);
        assert!(receiver.try_recv().is_err());
        assert!(replacement_receiver.try_recv().is_err());
    }
}
