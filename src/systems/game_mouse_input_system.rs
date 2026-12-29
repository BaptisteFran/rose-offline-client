use bevy::{
    ecs::query::WorldQuery,
    input::Input,
    math::{Ray, Vec3},
    prelude::{
        Camera, Camera3d, Entity, EventWriter, Events, GlobalTransform, KeyCode, MouseButton,
        Projection, Query, Res, ResMut, Visibility, With,
    },
    window::{CursorGrabMode, PrimaryWindow, Window},
};
use bevy_egui::EguiContexts;
use bevy_rapier3d::prelude::{CollisionGroups, QueryFilter, RapierContext};

use rose_game_common::components::{HealthPoints, ItemDrop, Team};

use super::{
    combat_targeting::AttackTargets,
    rosebrowser_controls::{ctrl_or_mac_cmd, ground_targeting::world_to_game, RoseBrowserInput},
};
use crate::{
    components::{
        ClanMembership, ClientEntity, ClientEntityType, ColliderParent, Dead, PartyInfo,
        PendingDamageList, PersonalStore, PlayerCharacter, Position, ZoneObject,
        COLLISION_FILTER_CLICKABLE, COLLISION_GROUP_PHYSICS_TOY, COLLISION_GROUP_PLAYER,
    },
    events::{MoveDestinationEffectEvent, PlayerCommandEvent},
    player_audit::{self, LocalPlayerAction},
    resources::{
        CurrentZone, GameData, SelectedTarget, TargetingType, UiCursorType, UiRequestedCursor,
    },
    rmlui::RmlUiPort,
    Config,
};

#[derive(WorldQuery)]
pub struct HitEntityQuery<'w> {
    team: Option<&'w Team>,
    clan: Option<&'w ClanMembership>,
    position: Option<&'w Position>,
    item_drop: Option<&'w ItemDrop>,
    zone_object: Option<&'w ZoneObject>,
    client_entity: Option<&'w ClientEntity>,
    personal_store: Option<&'w PersonalStore>,
    dead: Option<&'w Dead>,
    health: Option<&'w HealthPoints>,
    pending_damage: Option<&'w PendingDamageList>,
    visibility: Option<&'w Visibility>,
}

fn acts_on_actor_click(mode: TargetingType, already_selected: bool, select_only: bool) -> bool {
    !select_only && (mode == TargetingType::SingleClick || already_selected)
}

#[derive(Debug, PartialEq, Eq)]
enum ActorAction {
    Approach,
    Attack,
}

fn actor_action(
    kind: ClientEntityType,
    hostile: bool,
    personal_store: bool,
    dead: bool,
) -> Option<ActorAction> {
    match kind {
        _ if dead => None,
        ClientEntityType::Npc => Some(ActorAction::Approach),
        ClientEntityType::Character if personal_store => Some(ActorAction::Approach),
        ClientEntityType::Monster | ClientEntityType::Character if hostile => {
            Some(ActorAction::Attack)
        }
        _ => None,
    }
}

fn cursor_ray_limit(
    ray: &Ray,
    camera_transform: &GlobalTransform,
    projection: Option<&Projection>,
) -> f32 {
    const DEFAULT_LIMIT: f32 = 10_000_000.0;
    let Some(Projection::Perspective(projection)) = projection else {
        return DEFAULT_LIMIT;
    };

    // The ray starts on the near plane, and off-axis rays travel farther than
    // `Projection::far` to reach the plane at view-space z = -far.
    let world_to_view = camera_transform.affine().inverse();
    let depth_per_unit = -world_to_view.transform_vector3(ray.direction).z;
    let remaining_depth = projection.far + world_to_view.transform_point3(ray.origin).z;
    let distance = remaining_depth / depth_per_unit;
    if depth_per_unit > 0.0 && distance.is_finite() {
        distance.clamp(0.0, DEFAULT_LIMIT)
    } else {
        DEFAULT_LIMIT
    }
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
pub fn game_mouse_input_system(
    mouse_button_input: Res<Input<MouseButton>>,
    keyboard: Res<Input<KeyCode>>,
    mut controls: ResMut<RoseBrowserInput>,
    query_window: Query<(Entity, &Window), With<PrimaryWindow>>,
    query_camera: Query<(&Camera, &GlobalTransform, Option<&Projection>), With<Camera3d>>,
    rapier_context: Res<RapierContext>,
    mut egui: EguiContexts,
    query_collider_parent: Query<&ColliderParent>,
    query_hit_entity: Query<HitEntityQuery>,
    query_player: Query<
        (Entity, &Team, Option<&ClanMembership>, Option<&PartyInfo>),
        With<PlayerCharacter>,
    >,
    mut player_command_events: EventWriter<PlayerCommandEvent>,
    mut move_destination_effect_events: EventWriter<MoveDestinationEffectEvent>,
    mut selected_target: ResMut<SelectedTarget>,
    mut ui_requested_cursor: ResMut<UiRequestedCursor>,
    mut audit: Option<ResMut<Events<LocalPlayerAction>>>,
    (config, rml_ui, data, zone): (
        Res<Config>,
        Option<Res<RmlUiPort>>,
        Option<Res<GameData>>,
        Option<Res<CurrentZone>>,
    ),
) {
    selected_target.hover = None;
    ui_requested_cursor.world_cursor = UiCursorType::Default;
    if controls.pointer_blocked
        || controls.touch_blocks_pointer()
        || rml_ui.is_some_and(|ui| ui.pointer_over_ui())
    {
        return;
    }

    let Ok((window_entity, window)) = query_window.get_single() else {
        return;
    };
    if !window.focused || window.cursor.grab_mode != CursorGrabMode::None {
        return;
    }
    let (Some(cursor_position), Some(ctx)) = (
        window.cursor_position(),
        egui.try_ctx_for_window_mut(window_entity),
    ) else {
        return;
    };
    if ctx.wants_pointer_input() || ctx.is_pointer_over_area() {
        return;
    }

    let (
        Ok((player, player_team, player_clan, player_party)),
        Ok((camera, camera_transform, projection)),
    ) = (query_player.get_single(), query_camera.get_single())
    else {
        return;
    };
    let Some(ray) = camera.viewport_to_world(camera_transform, cursor_position) else {
        return;
    };
    let aiming = controls.ground.is_active();
    let mut groups = !COLLISION_GROUP_PHYSICS_TOY;
    if !aiming {
        groups &= !COLLISION_GROUP_PLAYER;
    }
    let actor_for_collider = |collider| {
        query_collider_parent
            .get(collider)
            .map_or(collider, |parent| parent.entity)
    };
    let visible_hit = |collider| {
        query_hit_entity
            .get(actor_for_collider(collider))
            .is_ok_and(|hit| {
                hit.client_entity.is_none() || hit.visibility != Some(&Visibility::Hidden)
            })
    };
    let hit = rapier_context
        .cast_ray(
            ray.origin,
            ray.direction,
            cursor_ray_limit(&ray, camera_transform, projection),
            false,
            QueryFilter::new()
                .groups(CollisionGroups::new(COLLISION_FILTER_CLICKABLE, groups))
                .predicate(&visible_hit),
        )
        .and_then(|(collider, distance)| {
            let entity = actor_for_collider(collider);
            let hit = query_hit_entity.get(entity).ok()?;
            Some((entity, hit, ray.get_point(distance)))
        });
    if let Some((_, hit, point)) = &hit {
        // Aim at the feet of a picked entity, not its collider's surface or the ground behind it.
        controls.ground.track(
            hit.position
                .map_or_else(|| world_to_game(*point), |p| p.position),
        );
    }

    let clicked = mouse_button_input.just_pressed(MouseButton::Left);
    if aiming && clicked {
        player_command_events.send(PlayerCommandEvent::ConfirmGroundTarget);
        // A WASD repath/stop in this frame must not overwrite the cast.
        controls.mouse_command = true;
    }

    let Some((entity, hit, point)) = hit else {
        return;
    };
    let clicked = clicked && !aiming;
    let mode = config.interface.targeting;
    let clear_on_move_or_loot = mode == TargetingType::SingleClick;

    let command = if hit.zone_object.is_some() {
        if !clicked || !config.interface.click_to_move {
            return;
        }
        if clear_on_move_or_loot {
            selected_target.selected = None;
        }
        player_audit::record(&mut audit, "movement.click");
        move_destination_effect_events.send(MoveDestinationEffectEvent::Show { position: point });
        Some(PlayerCommandEvent::Move(
            Position::new(Vec3::new(
                point.x * 100.0,
                -point.z * 100.0,
                (point.y * 100.0).max(0.0),
            )),
            None,
        ))
    } else if hit.item_drop.is_some() {
        selected_target.hover = Some(entity);
        ui_requested_cursor.world_cursor = UiCursorType::PickupItem;
        if !clicked {
            return;
        }
        if clear_on_move_or_loot {
            selected_target.selected = None;
        }
        hit.position
            .map(|position| PlayerCommandEvent::Move(position.clone(), Some(entity)))
    } else if let Some(client) = hit.client_entity.filter(|_| entity != player) {
        let dead = hit.dead.is_some()
            || hit.health.is_some_and(|health| health.hp <= 0)
            || hit
                .pending_damage
                .is_some_and(PendingDamageList::has_fatal_damage);
        let kind = client.entity_type;
        if kind == ClientEntityType::ItemDrop || (dead && kind != ClientEntityType::Character) {
            return;
        }
        let attack_targets = AttackTargets {
            player,
            team: player_team,
            clan: player_clan,
            party: player_party,
            pvp_zone: data
                .as_deref()
                .zip(zone.as_deref())
                .is_some_and(|(data, zone)| data.pvp_zones.contains(&zone.id)),
        };
        let hostile = hit
            .team
            .is_some_and(|team| attack_targets.permits(entity, client, team, hit.clan));
        let action = actor_action(kind, hostile, hit.personal_store.is_some(), dead);
        selected_target.hover = Some(entity);
        ui_requested_cursor.world_cursor = match (kind, &action) {
            (_, Some(ActorAction::Attack)) => UiCursorType::Attack,
            (ClientEntityType::Npc, _) => UiCursorType::Npc,
            (ClientEntityType::Character, _) => UiCursorType::User,
            _ => UiCursorType::Default,
        };
        if !clicked {
            return;
        }
        let already_selected = selected_target.selected == Some(entity);
        selected_target.selected = Some(entity);
        if !acts_on_actor_click(mode, already_selected, ctrl_or_mac_cmd(&keyboard)) {
            return;
        }
        match action {
            Some(ActorAction::Approach) => hit
                .position
                .map(|position| PlayerCommandEvent::Move(position.clone(), Some(entity))),
            Some(ActorAction::Attack) => Some(PlayerCommandEvent::Attack(entity)),
            None => None,
        }
    } else {
        None
    };
    if let Some(command) = command {
        player_command_events.send(command);
        controls.mouse_command = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursor_ray_limit_intersects_the_far_plane_at_the_center_and_off_axis() {
        use bevy::prelude::{PerspectiveProjection, Transform};

        let camera = GlobalTransform::from(
            Transform::from_xyz(8.0, 4.0, -3.0).looking_at(Vec3::ZERO, Vec3::Y),
        );
        let view_to_world = camera.affine();
        let far = 50.0;
        let near = 0.5;
        let projection = Projection::Perspective(PerspectiveProjection {
            near,
            far,
            ..Default::default()
        });
        for direction in [Vec3::NEG_Z, Vec3::new(0.6, 0.0, -0.8)] {
            let ray = Ray {
                origin: view_to_world.transform_point3(direction * (near / -direction.z)),
                direction: view_to_world.transform_vector3(direction),
            };
            let limit = cursor_ray_limit(&ray, &camera, Some(&projection));
            assert!((limit - (far - near) / -direction.z).abs() < 1e-4);
        }
    }

    #[test]
    fn rosebrowser_actor_click_modes_and_ctrl_click() {
        for mode in [TargetingType::SingleClick, TargetingType::DoubleClick] {
            for selected in [true, false] {
                assert!(!acts_on_actor_click(mode, selected, true));
                assert_eq!(
                    acts_on_actor_click(mode, selected, false),
                    mode == TargetingType::SingleClick || selected
                );
            }
        }
    }

    #[test]
    fn rosebrowser_click_actions_do_not_attack_friendly_or_dead_actors() {
        use ClientEntityType::*;

        assert_eq!(
            actor_action(Monster, true, false, false),
            Some(ActorAction::Attack)
        );
        assert_eq!(actor_action(Monster, false, false, false), None);
        assert_eq!(actor_action(Monster, true, false, true), None);
        assert_eq!(actor_action(Character, false, false, false), None);
        assert_eq!(actor_action(Character, true, false, true), None);
        assert_eq!(
            actor_action(Character, false, true, false),
            Some(ActorAction::Approach)
        );
        assert_eq!(
            actor_action(Npc, false, false, false),
            Some(ActorAction::Approach)
        );
    }
}
