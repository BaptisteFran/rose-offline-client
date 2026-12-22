use std::cmp::Reverse;

use bevy::{
    ecs::system::ParamSet,
    prelude::{Commands, Entity, EventReader, EventWriter, Local, Query, Res, ResMut, With},
};
use bevy_egui::{egui, EguiContexts};
use rose_data::ClanMemberPosition;
use rose_game_common::{
    components::{CharacterInfo, Inventory, Level},
    messages::{
        client::ClientMessage,
        server::{ClanActionError, ServerMessage},
    },
};

use crate::{
    components::{Clan, ClanMember, ClanMembership, PlayerCharacter},
    events::{ChatboxEvent, ClanDialogEvent, MessageBoxEvent},
    resources::{GameConnection, GameData, UiResources, WorldConnection},
    rosebrowser_features::RoseBrowserEvent,
    ui::{rose_style, UiStateWindows},
};

use super::{
    ui_create_clan::draw_clan_mark,
    ui_party_system::{confirm_game_action, game_prompt_action},
};
use ClanMemberPosition::{Commander, DeputyMaster, Junior, Master, Penalty, Senior, Veteran};

#[cfg(feature = "rmlui")]
use crate::{
    rmlui::RmlUiPort,
    ui::{native_ui_blocks_rml_pointer, UiStateDragAndDrop},
};

#[cfg(feature = "rmlui")]
mod rml;

type ClanDetails<'a> = (&'a Clan, ClanMemberPosition, u64);

#[derive(Default)]
pub struct UiStateClan {
    opened: Option<(Entity, u32)>,
    show_skills: bool,
    prompt: Option<ClanPrompt>,
    #[cfg(feature = "rmlui")]
    presentation: rml::Presentation,
}

enum ClanPrompt {
    Invite(String),
    Successor(Option<String>),
}

#[cfg_attr(feature = "rmlui", derive(Clone, Debug, PartialEq, Eq))]
enum ClanChange {
    Leave,
    Kick(String),
    Rank {
        name: String,
        from: ClanMemberPosition,
        to: ClanMemberPosition,
    },
    TransferAndLeave(String),
}

pub fn ui_clan_system(
    mut commands: Commands,
    mut egui: EguiContexts,
    player: Query<
        (
            Entity,
            &CharacterInfo,
            Option<&Clan>,
            Option<&ClanMembership>,
            Option<&Level>,
            Option<&Inventory>,
        ),
        With<PlayerCharacter>,
    >,
    mut state: Local<UiStateClan>,
    mut windows: ResMut<UiStateWindows>,
    mut updates: EventReader<RoseBrowserEvent>,
    mut clan_dialog_events: EventReader<ClanDialogEvent>,
    mut prompts: ParamSet<(EventWriter<MessageBoxEvent>, EventReader<MessageBoxEvent>)>,
    mut chat: EventWriter<ChatboxEvent>,
    connection: Option<Res<GameConnection>>,
    world_connection: Option<Res<WorldConnection>>,
    ui_resources: Res<UiResources>,
    game_data: Res<GameData>,
    #[cfg(feature = "rmlui")] mut port: Option<ResMut<RmlUiPort>>,
    #[cfg(feature = "rmlui")] dnd: Res<UiStateDragAndDrop>,
) {
    let player = player.get_single().ok();
    let connection = connection
        .as_deref()
        .filter(|connection| !connection.client_message_tx.is_closed());
    let world_connection = world_connection
        .as_deref()
        .filter(|connection| !connection.client_message_tx.is_closed());
    let mut refresh = false;
    let mut left = false;

    for RoseBrowserEvent(message) in updates.iter() {
        match message {
            ServerMessage::ClanLeft => {
                if let Some((entity, ..)) = player {
                    commands.entity(entity).remove::<(Clan, ClanMembership)>();
                }
                chat.send(ChatboxEvent::System(
                    "You are no longer a member of that clan.".into(),
                ));
                left = true;
            }
            ServerMessage::ClanInvite {
                inviter_name,
                clan_name,
            } => {
                if let (Some((entity, _, _, membership, ..)), Some(connection)) =
                    (player, connection)
                {
                    if membership.is_some() && !left {
                        connection
                            .client_message_tx
                            .send(ClientMessage::ClanInviteReply {
                                inviter_name: inviter_name.clone(),
                                accepted: false,
                            })
                            .ok();
                    } else {
                        show_clan_invitation(
                            &mut prompts.p0(),
                            connection,
                            entity,
                            inviter_name,
                            clan_name,
                        );
                    }
                }
            }
            ServerMessage::ClanInviteResult {
                invited_name,
                result,
            } => {
                refresh |= *result == 0;
                if let Some(message) = invite_result(invited_name, *result) {
                    chat.send(ChatboxEvent::System(message));
                }
            }
            ServerMessage::ClanActionError { error } => {
                chat.send(ChatboxEvent::System(action_error(error).into()));
            }
            ServerMessage::ClanMemberListChanged => refresh = true,
            _ => {}
        }
    }

    // Route NPC opens here as well so the creation editor never publishes the menu panel.
    for ClanDialogEvent::Open in clan_dialog_events.iter() {
        open_creation(&mut windows);
    }
    let Some((entity, me, clan, membership, _level, _inventory)) = player else {
        *state = UiStateClan::default();
        #[cfg(feature = "rmlui")]
        rml::hide(
            egui.ctx_mut(),
            port.as_deref_mut().map(|port| &mut port.clan),
            &mut state.presentation,
        );
        return;
    };
    // ClanLeft removes the components via deferred commands; hide the old roster now.
    let membership = membership.filter(|_| !left);
    let clan_id = membership.map(|member| member.clan_unique_id.get());
    if clan_id.is_some() && windows.create_clan_open {
        windows.create_clan_open = false;
        windows.clan_open = true;
    }
    let opened = clan_id.filter(|_| windows.clan_open).map(|id| (entity, id));
    if state.opened != opened {
        state.opened = opened;
        state.show_skills = false;
        state.prompt = None;
        refresh |= opened.is_some();
    }

    let details = membership
        .zip(clan.filter(|clan| windows.clan_open && Some(clan.unique_id.get()) == clan_id))
        .map(|(membership, clan)| {
            let (rank, contribution) = own_rank(clan, membership, &me.name);
            (clan, rank, contribution)
        });
    check_prompt(&mut state.prompt, details, &me.name);

    #[cfg(feature = "rmlui")]
    let handled = {
        let ctx = egui.ctx_mut();
        match port.as_deref_mut() {
            Some(port)
                if port.clan.ready
                    && windows.clan_open
                    && !windows.menu_open
                    && !windows.create_clan_open =>
            {
                let pending_modal = prompts
                    .p1()
                    .iter()
                    .any(|event| matches!(event, MessageBoxEvent::Show { modal: true, .. }));
                let blocked = pending_modal
                    || port.native_pointer_blocked()
                    || port.message_box.visible
                    || windows.settings_open
                    || windows.exit_open
                    || !ctx.input(|input| input.raw.focused)
                    || dnd.dragged_item.is_some()
                    || native_ui_blocks_rml_pointer(ctx, &windows, &dnd, port);
                let view = rml::View {
                    entity,
                    own_name: &me.name,
                    clan_id,
                    details,
                    requirements: super::ui_create_clan::creation_requirements(
                        _level.map_or(0, |level| level.level),
                        _inventory.map_or(0, |inventory| inventory.money.0),
                    ),
                };
                refresh |= rml::present(
                    ctx,
                    &mut port.clan,
                    &mut windows,
                    &mut state,
                    view,
                    connection,
                    world_connection.is_some(),
                    &ui_resources,
                    &game_data,
                    &mut prompts.p0(),
                    blocked,
                );
                true
            }
            port => {
                let ready = port.as_ref().is_some_and(|port| port.clan.ready);
                rml::hide(
                    ctx,
                    port.map(|port| &mut port.clan),
                    &mut state.presentation,
                );
                ready
            }
        }
    };
    #[cfg(not(feature = "rmlui"))]
    let handled = false;

    if !handled && opened.is_some() {
        refresh |= draw_egui(
            egui.ctx_mut(),
            &mut windows.clan_open,
            &mut state,
            entity,
            &me.name,
            details,
            connection,
            world_connection.is_some(),
            &ui_resources,
            &game_data,
            &mut prompts.p0(),
        );
    }
    if !windows.clan_open {
        state.opened = None;
        state.prompt = None;
    }
    if refresh && clan_id.is_some() {
        if let Some(connection) = world_connection {
            connection
                .client_message_tx
                .send(ClientMessage::ClanGetMemberList)
                .ok();
        }
    }
}

fn open_creation(windows: &mut UiStateWindows) {
    windows.clan_open = false;
    windows.create_clan_open = true;
}

fn check_prompt(prompt: &mut Option<ClanPrompt>, details: Option<ClanDetails<'_>>, own_name: &str) {
    let Some((clan, rank, _)) = details else {
        *prompt = None;
        return;
    };
    match prompt {
        Some(ClanPrompt::Invite(_)) if rank < Commander => *prompt = None,
        Some(ClanPrompt::Successor(_)) if rank != Master => *prompt = None,
        Some(ClanPrompt::Successor(selected)) => {
            if selected.as_ref().is_some_and(|name| {
                name.eq_ignore_ascii_case(own_name) || clan.find_member(name).is_none()
            }) {
                *selected = None;
            }
        }
        _ => {}
    }
}

fn draw_egui(
    ctx: &egui::Context,
    open: &mut bool,
    state: &mut UiStateClan,
    entity: Entity,
    own_name: &str,
    details: Option<ClanDetails<'_>>,
    connection: Option<&GameConnection>,
    can_refresh: bool,
    ui_resources: &UiResources,
    game_data: &GameData,
    prompts: &mut EventWriter<MessageBoxEvent>,
) -> bool {
    let center = ctx.input(|input| input.screen_rect().center());
    let mut refresh = false;
    let mut change = None;
    egui::Window::new("Clan")
        .frame(rose_style::panel())
        .pivot(egui::Align2::CENTER_CENTER)
        .default_pos(center)
        .default_width(620.0)
        .collapsible(false)
        .open(open)
        .show(ctx, |ui| {
            let Some((clan, rank, contribution)) = details else {
                ui.label("Waiting for clan information…");
                return;
            };
            ui.horizontal(|ui| {
                draw_clan_mark(ui, ui_resources, clan.mark, 32.0);
                ui.heading(&clan.name);
                ui.label(format!("Level {}", clan.level.0));
            });
            ui.label(if clan.description.is_empty() {
                "No clan description."
            } else {
                &clan.description
            });
            ui.horizontal_wrapped(|ui| {
                ui.label(format!("Points: {}", format_amount(clan.points.0)));
                ui.label(format!("Treasury: {} Zulie", format_amount(clan.money.0)));
                ui.label(format!("Your rank: {}", rank_name(game_data, rank)));
                ui.label(format!("Contribution: {}", format_amount(contribution)));
            });
            if ui
                .add_enabled(connection.is_some(), rose_style::button("Leave clan"))
                .clicked()
            {
                if rank == Master {
                    state.prompt = Some(ClanPrompt::Successor(None));
                    refresh = true;
                } else {
                    change = Some(ClanChange::Leave);
                }
            }
            if let Some(connection) = connection {
                if let Some(prompt) = &mut state.prompt {
                    ui.separator();
                    let (close, action) =
                        draw_clan_prompt(ui, prompt, clan, own_name, connection, prompts);
                    if close {
                        state.prompt = None;
                    }
                    change = change.take().or(action);
                }
            }
            ui.separator();
            ui.horizontal(|ui| {
                ui.selectable_value(&mut state.show_skills, false, "Members");
                ui.selectable_value(&mut state.show_skills, true, "Skills");
            });
            if state.show_skills {
                draw_skills(ui, clan, game_data);
            } else {
                ui.horizontal_wrapped(|ui| {
                    ui.label(member_count(clan));
                    if rank >= Commander
                        && ui
                            .add_enabled(connection.is_some(), rose_style::button("Invite player"))
                            .clicked()
                    {
                        state.prompt = Some(ClanPrompt::Invite(String::new()));
                    }
                    if ui
                        .add_enabled(can_refresh, rose_style::button("Refresh"))
                        .clicked()
                    {
                        refresh = true;
                    }
                });
                change = change.take().or(draw_members(
                    ui,
                    clan,
                    rank,
                    own_name,
                    game_data,
                    connection.is_some(),
                ));
            }
        });
    if let (Some((clan, ..)), Some(change), Some(connection)) = (details, change, connection) {
        confirm_clan_change(change, entity, clan, game_data, prompts, connection);
    }
    refresh
}

fn draw_clan_prompt(
    ui: &mut egui::Ui,
    prompt: &mut ClanPrompt,
    clan: &Clan,
    own_name: &str,
    connection: &GameConnection,
    prompts: &mut EventWriter<MessageBoxEvent>,
) -> (bool, Option<ClanChange>) {
    match prompt {
        ClanPrompt::Invite(name) => {
            ui.label("Enter the name of the player to invite:");
            ui.add(
                egui::TextEdit::singleline(name)
                    .char_limit(20)
                    .hint_text("Player name"),
            );
            let mut close = false;
            ui.horizontal(|ui| {
                if ui.add(rose_style::button("Invite")).clicked() {
                    close = submit_invite(name, own_name, connection, prompts);
                }
                close |= ui.button("Cancel").clicked();
            });
            (close, None)
        }
        ClanPrompt::Successor(selected) => {
            ui.label("Choose a successor before leaving the clan.");
            let successors: Vec<_> = sorted_members(clan)
                .into_iter()
                .filter(|member| !member.name.eq_ignore_ascii_case(own_name))
                .collect();
            if successors.is_empty() {
                ui.weak("No other members are available to take leadership.");
            }
            egui::ScrollArea::vertical()
                .id_source("clan_successors")
                .max_height(105.0)
                .show(ui, |ui| {
                    for member in successors {
                        let label = if member.channel_id.is_some() {
                            member.name.clone()
                        } else {
                            format!("{} (Offline)", member.name)
                        };
                        if ui
                            .selectable_label(selected.as_ref() == Some(&member.name), label)
                            .clicked()
                        {
                            *selected = Some(member.name.clone());
                        }
                    }
                });
            ui.horizontal(|ui| {
                let transfer = ui
                    .add_enabled(selected.is_some(), rose_style::button("Transfer and leave"))
                    .clicked();
                let cancel = ui.button("Cancel").clicked();
                (
                    transfer || cancel,
                    if transfer {
                        selected.take().map(ClanChange::TransferAndLeave)
                    } else {
                        None
                    },
                )
            })
            .inner
        }
    }
}

fn member_count(clan: &Clan) -> String {
    if clan.members.is_empty() {
        return "Waiting for the member list…".into();
    }
    let online = clan
        .members
        .iter()
        .filter(|member| member.channel_id.is_some())
        .count();
    format!("{online} online / {} members", clan.members.len())
}

fn sorted_members(clan: &Clan) -> Vec<&ClanMember> {
    let mut members = clan.members.iter().collect::<Vec<_>>();
    members.sort_by_cached_key(|member| {
        (
            member.channel_id.is_none(),
            Reverse(member.position),
            member.name.to_ascii_lowercase(),
        )
    });
    members
}

fn draw_members(
    ui: &mut egui::Ui,
    clan: &Clan,
    own_rank: ClanMemberPosition,
    own_name: &str,
    data: &GameData,
    connected: bool,
) -> Option<ClanChange> {
    let mut change = None;
    egui::ScrollArea::both()
        .id_source("clan_roster")
        .max_height(275.0)
        .show(ui, |ui| {
            egui::Grid::new("clan_member_columns")
                .striped(true)
                .show(ui, |ui| {
                    for title in [
                        "Status",
                        "Name",
                        "Rank",
                        "Lv.",
                        "Job",
                        "Contribution",
                        "Actions",
                    ] {
                        ui.strong(title);
                    }
                    ui.end_row();
                    for member in sorted_members(clan) {
                        if member.channel_id.is_some() {
                            ui.colored_label(egui::Color32::LIGHT_GREEN, "Online");
                        } else {
                            ui.weak("Offline");
                        }
                        ui.label(&member.name);
                        ui.label(rank_name(data, member.position));
                        ui.label(if member.level.level > 0 {
                            member.level.level.to_string()
                        } else {
                            "–".into()
                        });
                        let job = data.string_database.get_job_name(member.job);
                        ui.label(if job.is_empty() {
                            member.job.to_string()
                        } else {
                            job.into()
                        });
                        ui.label(format_amount(member.contribution.0));
                        ui.push_id(&member.name, |ui| {
                            if let Some((promote, demote)) = member_permissions(
                                own_rank,
                                member.position,
                                member.name.eq_ignore_ascii_case(own_name),
                            ) {
                                ui.add_enabled_ui(connected, |ui| {
                                    ui.horizontal(|ui| {
                                        for (label, position) in
                                            [("Promote", promote), ("Demote", demote)]
                                        {
                                            if let Some(to) = position {
                                                if ui.add(rose_style::button(label)).clicked() {
                                                    change = Some(ClanChange::Rank {
                                                        name: member.name.clone(),
                                                        from: member.position,
                                                        to,
                                                    });
                                                }
                                            }
                                        }
                                        if ui.add(rose_style::button("Kick")).clicked() {
                                            change = Some(ClanChange::Kick(member.name.clone()));
                                        }
                                    });
                                });
                            } else {
                                ui.label("–");
                            }
                        });
                        ui.end_row();
                    }
                });
        });
    change
}

fn draw_skills(ui: &mut egui::Ui, clan: &Clan, data: &GameData) {
    if clan.skills.is_empty() {
        ui.weak("This clan has no clan skills yet.");
    }
    egui::ScrollArea::vertical()
        .id_source("clan_skills")
        .max_height(275.0)
        .show(ui, |ui| {
            for &id in &clan.skills {
                if let Some(skill) = data
                    .skills
                    .get_skill(id)
                    .filter(|skill| !skill.name.is_empty())
                {
                    ui.label(skill.name);
                } else {
                    ui.label(format!("Clan skill #{}", id.get()));
                }
            }
        });
}

fn own_rank(clan: &Clan, membership: &ClanMembership, name: &str) -> (ClanMemberPosition, u64) {
    clan.members
        .iter()
        .find(|member| member.name.eq_ignore_ascii_case(name))
        .map_or((membership.position, membership.contribution.0), |member| {
            (member.position, member.contribution.0)
        })
}

type RankChanges = (Option<ClanMemberPosition>, Option<ClanMemberPosition>);

fn member_permissions(
    actor: ClanMemberPosition,
    target: ClanMemberPosition,
    is_self: bool,
) -> Option<RankChanges> {
    const RANKS: [ClanMemberPosition; 7] = [
        Penalty,
        Junior,
        Senior,
        Veteran,
        Commander,
        DeputyMaster,
        Master,
    ];
    if is_self || actor < DeputyMaster || target >= actor {
        return None;
    }
    let promote = (target < Commander || target == Commander && actor == Master)
        .then(|| RANKS[target as usize + 1]);
    let demote = (target > Penalty).then(|| RANKS[target as usize - 1]);
    Some((promote, demote))
}

fn confirm_clan_change(
    change: ClanChange,
    entity: Entity,
    clan: &Clan,
    data: &GameData,
    prompts: &mut EventWriter<MessageBoxEvent>,
    connection: &GameConnection,
) {
    let clan_id = clan.unique_id.get();
    let question = match &change {
        ClanChange::Leave => "Are you sure you want to leave the clan?".into(),
        ClanChange::Kick(name) => format!("Are you sure you want to kick {name} from the clan?"),
        ClanChange::Rank { name, to, .. } => {
            format!("Change {name}'s rank to {}?", rank_name(data, *to))
        }
        ClanChange::TransferAndLeave(name) => {
            format!("Transfer clan leadership to {name} and leave the clan? This cannot be undone.")
        }
    };
    confirm_game_action(prompts, connection, question, move |world| {
        let clan = world.get::<Clan>(entity)?;
        let membership = world.get::<ClanMembership>(entity)?;
        let me = world.get::<CharacterInfo>(entity)?;
        if clan.unique_id.get() != clan_id || membership.clan_unique_id.get() != clan_id {
            return None;
        }
        let (rank, _) = own_rank(clan, membership, &me.name);
        match change {
            ClanChange::Leave => (rank < Master).then_some(ClientMessage::ClanLeave),
            ClanChange::Kick(name) => {
                let target = clan.find_member(&name)?;
                member_permissions(rank, target.position, name.eq_ignore_ascii_case(&me.name))?;
                Some(ClientMessage::ClanKick { kicked_name: name })
            }
            ClanChange::Rank { name, from, to } => {
                let target = clan.find_member(&name)?;
                let (promote, demote) =
                    member_permissions(rank, target.position, name.eq_ignore_ascii_case(&me.name))?;
                (target.position == from && (promote == Some(to) || demote == Some(to))).then_some(
                    ClientMessage::ClanChangePosition {
                        target_name: name,
                        new_position: to,
                    },
                )
            }
            ClanChange::TransferAndLeave(name) => (rank == Master
                && !name.eq_ignore_ascii_case(&me.name)
                && clan.find_member(&name).is_some())
            .then_some(ClientMessage::ClanTransferLeadershipAndLeave {
                successor_name: name,
            }),
        }
    });
}

fn show_clan_invitation(
    prompts: &mut EventWriter<MessageBoxEvent>,
    connection: &GameConnection,
    player: Entity,
    inviter: &str,
    clan: &str,
) {
    let reply = |accept| {
        let inviter_name = inviter.to_owned();
        game_prompt_action(connection, move |world| {
            world.get::<PlayerCharacter>(player)?;
            Some(ClientMessage::ClanInviteReply {
                inviter_name,
                accepted: accept && world.get::<ClanMembership>(player).is_none(),
            })
        })
    };
    prompts.send(MessageBoxEvent::Show {
        message: format!("{inviter} invites you to join clan {clan}."),
        modal: true,
        ok: Some(reply(true)),
        cancel: Some(reply(false)),
    });
}

fn submit_invite(
    name: &str,
    own_name: &str,
    connection: &GameConnection,
    prompts: &mut EventWriter<MessageBoxEvent>,
) -> bool {
    match invite_name(name, own_name) {
        Ok(name) => connection
            .client_message_tx
            .send(ClientMessage::ClanInvite {
                invited_name: name.into(),
            })
            .is_ok(),
        Err(error) => {
            prompts.send(MessageBoxEvent::Show {
                message: error.into(),
                modal: true,
                ok: None,
                cancel: None,
            });
            false
        }
    }
}

fn invite_name<'a>(name: &'a str, own_name: &str) -> Result<&'a str, &'static str> {
    let name = name.trim();
    if !(4..=20).contains(&name.len()) || !name.bytes().all(|c| c.is_ascii_alphanumeric()) {
        Err("Player name must contain 4–20 letters or numbers.")
    } else if name.eq_ignore_ascii_case(own_name) {
        Err("You cannot invite yourself to the clan.")
    } else {
        Ok(name)
    }
}

fn invite_result(name: &str, result: u8) -> Option<String> {
    Some(match result {
        0 => format!("{name} joined the clan."),
        1 => format!("{name} declined the clan invitation."),
        2 => format!("{name} already belongs to a clan."),
        3 => "Only clan commanders and leaders may invite players.".into(),
        4 => "The clan invitation is no longer valid.".into(),
        5 => format!("Clan invitation sent to {name}."),
        6 => format!("{name} already has a pending clan invitation from you."),
        7 => format!("Player {name} is not connected."),
        _ => return None,
    })
}

fn action_error(error: &ClanActionError) -> &'static str {
    match error {
        ClanActionError::NoPermission => "You do not have permission to do that.",
        ClanActionError::TargetIsMaster => "The clan leader cannot be targeted.",
        ClanActionError::TargetNotFound => "That clan member could not be found.",
        ClanActionError::TargetHigherOrEqualRank => {
            "You cannot target a member of equal or higher rank."
        }
        ClanActionError::CannotTargetSelf => "You cannot target yourself.",
        ClanActionError::NotInClan => "You are not in a clan.",
    }
}

fn rank_name(data: &GameData, rank: ClanMemberPosition) -> &str {
    let localized = data.string_database.get_clan_member_position(rank);
    if !localized.is_empty() {
        return localized;
    }
    match rank {
        Penalty => "Penalty",
        Junior => "Junior",
        Senior => "Senior",
        Veteran => "Veteran",
        Commander => "Commander",
        DeputyMaster => "Deputy Master",
        Master => "Master",
    }
}

fn format_amount(amount: impl ToString) -> String {
    let raw = amount.to_string();
    let (sign, digits) = raw
        .strip_prefix('-')
        .map_or(("", raw.as_str()), |digits| ("-", digits));
    let mut formatted = String::from(sign);
    for (index, digit) in digits.bytes().enumerate() {
        if index != 0 && (digits.len() - index) % 3 == 0 {
            formatted.push(',');
        }
        formatted.push(char::from(digit));
    }
    formatted
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clan_member_actions_respect_the_web_rank_boundaries() {
        assert_eq!(member_permissions(Commander, Junior, false), None);
        assert_eq!(member_permissions(DeputyMaster, DeputyMaster, false), None);
        assert_eq!(member_permissions(Master, Master, true), None);
        assert_eq!(
            member_permissions(Master, Penalty, false),
            Some((Some(Junior), None))
        );
        assert_eq!(
            member_permissions(DeputyMaster, Commander, false),
            Some((None, Some(Veteran)))
        );
        assert_eq!(
            member_permissions(Master, Commander, false),
            Some((Some(DeputyMaster), Some(Veteran)))
        );
        assert_eq!(
            member_permissions(Master, DeputyMaster, false),
            Some((None, Some(Commander)))
        );
    }

    #[test]
    fn invites_require_a_valid_name_other_than_the_player() {
        assert_eq!(invite_name("  Alice42 ", "Rose"), Ok("Alice42"));
        for name in ["Al", "alice 42", "Alice-L", "rosE"] {
            assert!(invite_name(name, "Rose").is_err());
        }
    }

    #[test]
    fn treasury_formatting_preserves_full_width_values() {
        assert_eq!(format_amount(1_234_567_890_123_i64), "1,234,567,890,123");
        assert_eq!(format_amount(-1000), "-1,000");
    }
}
