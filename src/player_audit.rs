use bevy::prelude::{
    in_state, App, Entity, Event, EventReader, Events, IntoSystemConfigs, Local, PostUpdate, Query,
    Res, ResMut, With,
};
use rose_game_common::{components::CharacterInfo, messages::client::ClientMessage};
use rose_network_irose::player_audit_packets::PLAYER_AUDIT_MAX_ACTIONS;

use crate::{
    components::PlayerCharacter,
    events::PlayerCommandEvent,
    resources::{AppState, CurrentZone, GameConnection, SelectedTarget},
    ui::UiStateWindows,
};

#[derive(Event)]
pub struct LocalPlayerAction(&'static str);

pub(crate) fn record(events: &mut Option<ResMut<Events<LocalPlayerAction>>>, action: &'static str) {
    if let Some(events) = events {
        events.send(LocalPlayerAction(action));
    }
}

pub(crate) fn install(app: &mut App) {
    app.add_event::<LocalPlayerAction>().add_systems(
        PostUpdate,
        publish_player_actions.run_if(in_state(AppState::Game)),
    );
}

#[derive(Default)]
struct ObservedUi {
    player: Option<Entity>,
    target: Option<Entity>,
    windows: UiStateWindows,
}

fn action_for_command(command: &PlayerCommandEvent) -> Option<&'static str> {
    Some(match command {
        PlayerCommandEvent::UseSkill(_) => "command.use_skill",
        PlayerCommandEvent::ConfirmGroundTarget => "target.ground_confirm",
        PlayerCommandEvent::DropItem(_) => "command.drop_item",
        PlayerCommandEvent::UseItem(_) => "command.use_item",
        PlayerCommandEvent::UseHotbar(..) => "command.use_hotbar",
        PlayerCommandEvent::SetHotbar(..) => "command.set_hotbar",
        PlayerCommandEvent::Attack(_) => "target.attack",
        // The network audit records each movement order. Gesture events describe local input.
        PlayerCommandEvent::Move(..) => return None,
        PlayerCommandEvent::UnequipAmmo(_) => "command.unequip_ammo",
        PlayerCommandEvent::UnequipEquipment(_) => "command.unequip_equipment",
        PlayerCommandEvent::UnequipVehicle(_) => "command.unequip_vehicle",
        PlayerCommandEvent::EquipAmmo(_) => "command.equip_ammo",
        PlayerCommandEvent::EquipEquipment(_) => "command.equip_equipment",
        PlayerCommandEvent::EquipVehicle(_) => "command.equip_vehicle",
        PlayerCommandEvent::DropMoney(_) => "command.drop_money",
        PlayerCommandEvent::BankDepositItem(_) => "command.bank_deposit_item",
        PlayerCommandEvent::BankWithdrawItem(_) => "command.bank_withdraw_item",
        PlayerCommandEvent::PickupDropItem(..) => "command.pickup_item",
        PlayerCommandEvent::PickupDropMoney(..) => "command.pickup_money",
    })
}

fn dialog_visibility(windows: &UiStateWindows) -> [(&'static str, bool); 29] {
    [
        ("character_info", windows.character_info_open),
        ("achievement_titles", windows.achievement_titles_open),
        ("clan", windows.clan_open),
        ("inventory", windows.inventory_open),
        ("skill_list", windows.skill_list_open),
        ("skill_tree", windows.skill_tree_open),
        ("quest_list", windows.quest_list_open),
        ("settings", windows.settings_open),
        ("menu", windows.menu_open),
        ("party", windows.party_open),
        ("party_options", windows.party_options_open),
        ("exit", windows.exit_open),
        ("chat", !windows.chat_hidden),
        ("minimap", !windows.minimap_hidden),
        ("friends", windows.friends_open),
        ("pet", windows.pet_open),
        ("item_mall", windows.item_mall_open),
        ("calendar", windows.calendar_open),
        ("roulette", windows.roulette_open),
        ("dungeon", windows.dungeon_open),
        ("craft", windows.craft_open),
        ("craft_shop", windows.craft_shop_open),
        ("inscribe_scroll", windows.inscribe_scroll_open),
        ("disassemble", windows.disassemble_open),
        ("personal_store_setup", windows.personal_store_setup_open),
        ("refine", windows.refine_open),
        ("help", windows.help_open),
        ("bank", windows.bank_open),
        ("create_clan", windows.create_clan_open),
    ]
}

fn dialog_changes(previous: &UiStateWindows, next: &UiStateWindows, actions: &mut Vec<String>) {
    for ((name, visible), (_, was_visible)) in dialog_visibility(next)
        .into_iter()
        .zip(dialog_visibility(previous))
    {
        if visible != was_visible {
            let transition = if visible {
                "dialog_open"
            } else {
                "dialog_close"
            };
            actions.push(format!("{transition}.{name}"));
        }
    }

    if previous.minimap_expanded != next.minimap_expanded {
        actions.push(
            if next.minimap_expanded {
                "minimap.expand"
            } else {
                "minimap.collapse"
            }
            .into(),
        );
    }
}

fn publish_player_actions(
    mut observed: Local<ObservedUi>,
    mut local_events: EventReader<LocalPlayerAction>,
    mut command_events: EventReader<PlayerCommandEvent>,
    players: Query<(Entity, &CharacterInfo), With<PlayerCharacter>>,
    windows: Res<UiStateWindows>,
    target: Res<SelectedTarget>,
    zone: Option<Res<CurrentZone>>,
    connection: Option<Res<GameConnection>>,
) {
    let Ok((player, character)) = players.get_single() else {
        *observed = ObservedUi::default();
        local_events.clear();
        command_events.clear();
        return;
    };

    let mut actions = Vec::new();
    actions.extend(local_events.iter().map(|event| event.0.to_owned()));
    actions.extend(
        command_events
            .iter()
            .filter_map(action_for_command)
            .map(str::to_owned),
    );

    if observed.player == Some(player) {
        dialog_changes(&observed.windows, &windows, &mut actions);
        if target.selected != observed.target {
            actions.push(
                if target.selected.is_some() {
                    "target.select"
                } else {
                    "target.clear"
                }
                .into(),
            );
        }
    }

    *observed = ObservedUi {
        player: Some(player),
        target: target.selected,
        windows: (*windows).clone(),
    };

    for action in &actions {
        log::info!(
            target: "player_audit",
            "event=client_action platform=native character_id={} zone_id={} action={action}",
            character.unique_id,
            zone.as_deref().map_or(0, |zone| zone.id.get()),
        );
    }

    if let Some(connection) = connection {
        for batch in actions.chunks(PLAYER_AUDIT_MAX_ACTIONS) {
            if connection
                .client_message_tx
                .send(ClientMessage::PlayerAudit {
                    actions: batch.to_vec(),
                })
                .is_err()
            {
                break;
            }
        }
    }
}
