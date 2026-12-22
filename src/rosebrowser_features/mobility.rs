//! Native game-route integration for server-authoritative mobility and costumes.

use bevy::{
    ecs::schedule::apply_deferred,
    prelude::{
        App, Commands, EventReader, IntoSystemConfigs, IntoSystemSetConfig, PostUpdate, PreUpdate,
        Query, Res, Update, Without, World,
    },
    transform::TransformSystem,
};
use rose_data::{EquipmentIndex, EquipmentItem, ItemType};
use rose_game_common::{
    components::{CharacterInfo, Costume, EffectivePlayerStats, MoveSpeed},
    messages::{client::ClientMessage, server::ServerMessage},
};
use rose_network_common::Packet;
use rose_network_irose::{
    game_client_packets::PacketClientChangeCostume,
    game_server_packets::{PacketServerUpdateCostume, PacketServerUpdateMount, ServerPackets},
};

use super::RoseBrowserEvent;
use crate::{
    animation::RoseAnimationSystem,
    asset_source::AssetDirectory,
    model_loader::{MountAppearanceCatalog, MountState},
    resources::ClientEntityList,
    systems::{
        ability_values_system, command_system, game_connection_system, update_position_system,
    },
    GameStages,
};

pub(super) fn encode_client(message: &ClientMessage) -> Option<Packet> {
    let ClientMessage::ChangeCostume {
        costume_index,
        item_slot,
    } = *message
    else {
        return None;
    };
    Some(Packet::from(&PacketClientChangeCostume {
        costume_index,
        item_slot,
    }))
}

pub(super) fn decode_server(packet: &Packet) -> anyhow::Result<Option<ServerMessage>> {
    if packet.command == ServerPackets::UpdateMount as u16 {
        let PacketServerUpdateMount {
            entity_id,
            item_number,
            run_speed,
        } = packet.try_into()?;
        Ok(Some(ServerMessage::UpdateMount {
            entity_id,
            item_number,
            run_speed,
        }))
    } else if packet.command == ServerPackets::UpdateCostume as u16 {
        let PacketServerUpdateCostume {
            entity_id,
            costume_index,
            item,
        } = packet.try_into()?;
        Ok(Some(ServerMessage::UpdateCostume {
            entity_id,
            costume_index,
            item,
        }))
    } else {
        Ok(None)
    }
}

pub(super) fn is_message(message: &ServerMessage) -> bool {
    matches!(
        message,
        ServerMessage::UpdateMount { .. } | ServerMessage::UpdateCostume { .. }
    )
}

/// Install once from the native app, passing `FilesystemConfig::shared_assets()`.
/// The parent decodes via `decode_server` and forwards the messages matched by
/// `is_message` as `RoseBrowserEvent(message)` from `game_connection_system`.
/// In particular, do not consume UpdateCostume in the old no-op match arm.
pub(crate) fn install(app: &mut App, shared_assets: AssetDirectory<'_>) {
    match MountAppearanceCatalog::load(shared_assets) {
        Ok(catalog) => {
            app.insert_resource(catalog);
        }
        Err(error) => log::warn!("Mount visuals disabled: {error:#}"),
    }
    // JoinZone/SpawnEntityCharacter and their appearance packets can be in
    // the same receive batch, even before AppState becomes Game.
    app.add_systems(
        PreUpdate,
        (apply_deferred, apply_server_updates)
            .chain()
            .after(game_connection_system),
    )
    .add_systems(
        Update,
        keep_server_mount_speed
            .after(ability_values_system)
            .before(command_system)
            .before(update_position_system),
    )
    .configure_set(
        PostUpdate,
        GameStages::AfterUpdate
            .after(RoseAnimationSystem)
            .before(TransformSystem::TransformPropagate),
    );
}

fn apply_server_updates(
    mut commands: Commands,
    mut events: EventReader<RoseBrowserEvent>,
    entities: Res<ClientEntityList>,
) {
    for RoseBrowserEvent(message) in events.iter() {
        let entity_id = match message {
            ServerMessage::UpdateMount { entity_id, .. }
            | ServerMessage::UpdateCostume { entity_id, .. } => *entity_id,
            _ => continue,
        };
        let Some(entity) = entities.client_entities.get(entity_id.0).copied().flatten() else {
            continue;
        };
        match message {
            ServerMessage::UpdateMount {
                item_number,
                run_speed,
                ..
            } => {
                let item_number = *item_number;
                let speed = *run_speed as f32;
                commands.add(move |world: &mut World| {
                    let Some(mut actor) = world.get_entity_mut(entity) else {
                        return;
                    };
                    if !actor.contains::<CharacterInfo>() {
                        return;
                    }
                    if let Some(item_number) = item_number {
                        actor.insert(MountState {
                            item_number,
                            run_speed: speed,
                        });
                    } else {
                        actor.remove::<MountState>();
                    }
                    if !actor.contains::<EffectivePlayerStats>() {
                        actor.insert(MoveSpeed::new(speed));
                    }
                });
            }
            ServerMessage::UpdateCostume {
                costume_index,
                item,
                ..
            } => {
                let index = *costume_index;
                if !valid_costume_update(index, item.as_ref()) {
                    continue;
                }
                let item = item.clone();
                commands.add(move |world: &mut World| {
                    let Some(mut actor) = world.get_entity_mut(entity) else {
                        return;
                    };
                    if !actor.contains::<CharacterInfo>() {
                        return;
                    }
                    if let Some(mut costume) = actor.get_mut::<Costume>() {
                        if costume.get_costume_item(index) != item.as_ref() {
                            *costume.get_costume_slot_mut(index) = item;
                        }
                    } else if item.is_some() {
                        let mut costume = Costume::default();
                        *costume.get_costume_slot_mut(index) = item;
                        actor.insert(costume);
                    }
                });
            }
            _ => unreachable!(),
        }
    }
}

fn valid_costume_update(index: EquipmentIndex, item: Option<&EquipmentItem>) -> bool {
    Costume::is_valid_costume_slot(index)
        && item.map_or(true, |item| {
            item.item.item_number != 0 && item.item.item_type == ItemType::from(index)
        })
}

fn keep_server_mount_speed(
    mut mounted: Query<(&MountState, &mut MoveSpeed), Without<EffectivePlayerStats>>,
) {
    for (mount, mut speed) in &mut mounted {
        if speed.speed != mount.run_speed {
            speed.speed = mount.run_speed;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::prelude::{EventWriter, Events, Local, ResMut, Vec3};
    use rose_data::{ItemReference, ZoneId};
    use rose_game_common::{
        components::{CharacterGender, Equipment},
        messages::ClientEntityId,
    };

    const ID: ClientEntityId = ClientEntityId(12);

    fn character() -> CharacterInfo {
        CharacterInfo {
            name: "rider".to_owned(),
            gender: CharacterGender::Male,
            race: 0,
            birth_stone: 0,
            job: 0,
            face: 0,
            hair: 0,
            rank: 0,
            fame: 0,
            fame_b: 0,
            fame_g: 0,
            revive_zone_id: ZoneId::new(1).unwrap(),
            revive_position: Vec3::ZERO,
            unique_id: 1,
        }
    }

    fn head(id: usize) -> EquipmentItem {
        EquipmentItem::new(ItemReference::head(id), 50).unwrap()
    }

    fn notify(app: &mut App, message: ServerMessage) {
        app.world
            .resource_mut::<Events<RoseBrowserEvent>>()
            .send(RoseBrowserEvent(message));
    }

    #[test]
    fn mobility_decodes_mount_and_costume_packets() {
        for item_number in [Some(6501), None] {
            let packet = Packet::from(&PacketServerUpdateMount {
                entity_id: ID,
                item_number,
                run_speed: 123,
            });
            let message = decode_server(&packet).unwrap().unwrap();
            assert!(is_message(&message));
            assert!(
                matches!(message, ServerMessage::UpdateMount { entity_id: ID, item_number: got, run_speed: 123 } if got == item_number)
            );
        }
        for item in [Some(head(55)), None] {
            let packet = Packet::from(&PacketServerUpdateCostume {
                entity_id: ID,
                costume_index: EquipmentIndex::Head,
                item: item.clone(),
            });
            let message = decode_server(&packet).unwrap().unwrap();
            assert!(is_message(&message));
            assert!(
                matches!(message, ServerMessage::UpdateCostume { entity_id: ID, costume_index: EquipmentIndex::Head, item: got } if got == item)
            );
        }
    }

    #[test]
    fn mobility_applies_costume_after_spawn_and_preserves_equipment() {
        fn route_spawn(
            mut once: Local<bool>,
            mut commands: Commands,
            mut entities: ResMut<ClientEntityList>,
            mut events: EventWriter<RoseBrowserEvent>,
        ) {
            if *once {
                return;
            }
            *once = true;
            let mut equipment = Equipment::default();
            equipment.equipped_items[EquipmentIndex::Head] = Some(head(2));
            entities.add(ID, commands.spawn((character(), equipment)).id());
            for id in [54, 55] {
                events.send(RoseBrowserEvent(ServerMessage::UpdateCostume {
                    entity_id: ID,
                    costume_index: EquipmentIndex::Head,
                    item: Some(head(id)),
                }));
            }
        }

        let mut app = App::new();
        app.init_resource::<ClientEntityList>()
            .add_event::<RoseBrowserEvent>()
            .add_systems(
                PreUpdate,
                (route_spawn, apply_deferred, apply_server_updates).chain(),
            );
        app.update();
        let actor = app.world.resource::<ClientEntityList>().get(ID).unwrap();
        let costume_item = |app: &App| {
            app.world
                .get::<Costume>(actor)
                .unwrap()
                .get_costume_item(EquipmentIndex::Head)
                .map(|item| item.item.item_number)
        };
        assert_eq!(costume_item(&app), Some(55));
        notify(
            &mut app,
            ServerMessage::UpdateCostume {
                entity_id: ID,
                costume_index: EquipmentIndex::Head,
                item: EquipmentItem::new(ItemReference::body(27), 50),
            },
        );
        notify(
            &mut app,
            ServerMessage::UpdateCostume {
                entity_id: ID,
                costume_index: EquipmentIndex::Ring,
                item: Some(head(25)),
            },
        );
        app.update();
        assert_eq!(costume_item(&app), Some(55));
        assert!(app
            .world
            .get::<Costume>(actor)
            .unwrap()
            .get_costume_item(EquipmentIndex::Ring)
            .is_none());

        notify(
            &mut app,
            ServerMessage::UpdateCostume {
                entity_id: ID,
                costume_index: EquipmentIndex::Head,
                item: None,
            },
        );
        app.update();
        assert_eq!(costume_item(&app), None);
        assert_eq!(
            app.world
                .get::<Equipment>(actor)
                .unwrap()
                .get_equipment_item(EquipmentIndex::Head),
            Some(&head(2))
        );
    }

    #[test]
    fn mobility_uses_packet_speed_even_without_a_visual_catalog() {
        let mut app = App::new();
        app.init_resource::<ClientEntityList>()
            .add_event::<RoseBrowserEvent>()
            .add_systems(PreUpdate, apply_server_updates)
            .add_systems(Update, keep_server_mount_speed);
        let actor = app.world.spawn((character(), MoveSpeed::new(400.0))).id();
        let send_mount = |app: &mut App, item_number, run_speed| {
            notify(
                app,
                ServerMessage::UpdateMount {
                    entity_id: ID,
                    item_number,
                    run_speed,
                },
            )
        };

        send_mount(&mut app, Some(6501), 650);
        app.update();
        app.world.resource_mut::<ClientEntityList>().add(ID, actor);
        app.update();
        assert!(app.world.get::<MountState>(actor).is_none());
        assert_eq!(app.world.get::<MoveSpeed>(actor).unwrap().speed, 400.0);

        send_mount(&mut app, Some(9999), 700);
        send_mount(&mut app, Some(9999), 710);
        app.update();
        assert_eq!(
            app.world.get::<MountState>(actor).unwrap().item_number,
            9999
        );
        app.world.get_mut::<MoveSpeed>(actor).unwrap().speed = 400.0;
        app.update();
        assert_eq!(app.world.get::<MoveSpeed>(actor).unwrap().speed, 710.0);

        send_mount(&mut app, None, 420);
        app.update();
        assert!(app.world.get::<MountState>(actor).is_none());
        assert_eq!(app.world.get::<MoveSpeed>(actor).unwrap().speed, 420.0);
    }
}
