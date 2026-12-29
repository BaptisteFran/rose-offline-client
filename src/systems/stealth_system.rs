use bevy::{
    ecs::system::SystemParam,
    prelude::{Assets, Entity, Handle, Local, Query, Res, ResMut, Visibility, With},
    utils::HashMap,
};
use rose_game_common::components::{StatusEffects, Team};

use super::combat_targeting::AttackTargets;
use crate::{
    components::{
        CharacterModel, ClanMembership, ClientEntity, ClientEntityType, PartyInfo, PlayerCharacter,
    },
    render::ObjectMaterial,
    resources::{CurrentZone, GameData, SelectedTarget},
};

type ActorView<'a> = (
    Entity,
    &'a ClientEntity,
    &'a Team,
    Option<&'a ClanMembership>,
);

fn concealed_from(viewer: &AttackTargets, (actor, client, team, clan): ActorView) -> bool {
    let opposing_pvp_team = client.entity_type == ClientEntityType::Character
        && viewer.pvp_zone
        && viewer.team.id != team.id;
    opposing_pvp_team || viewer.permits(actor, client, team, clan)
}

#[derive(SystemParam)]
pub(crate) struct StealthView<'w, 's> {
    player: Query<
        'w,
        's,
        (
            Entity,
            &'static Team,
            Option<&'static ClanMembership>,
            Option<&'static PartyInfo>,
        ),
        With<PlayerCharacter>,
    >,
    data: Option<Res<'w, GameData>>,
    zone: Option<Res<'w, CurrentZone>>,
}

impl StealthView<'_, '_> {
    fn viewer(&self) -> Option<AttackTargets<'_>> {
        let (player, team, clan, party) = self.player.get_single().ok()?;
        Some(AttackTargets {
            player,
            team,
            clan,
            party,
            pvp_zone: self
                .data
                .as_deref()
                .zip(self.zone.as_deref())
                .is_some_and(|(data, zone)| data.pvp_zones.contains(&zone.id)),
        })
    }
}

pub(crate) fn stealth_visibility_system(
    view: StealthView,
    mut actors: Query<(ActorView, &StatusEffects, &mut Visibility)>,
    mut selected_target: ResMut<SelectedTarget>,
    mut original_visibility: Local<HashMap<Entity, Visibility>>,
) {
    let viewer = view.viewer();

    for (actor_view, effects, mut visibility) in &mut actors {
        let (actor, ..) = actor_view;
        let hidden = effects.is_disguised()
            && viewer
                .as_ref()
                .is_some_and(|viewer| concealed_from(viewer, actor_view));
        if hidden {
            if selected_target.selected == Some(actor) {
                selected_target.selected = None;
            }
            if selected_target.hover == Some(actor) {
                selected_target.hover = None;
            }

            if *visibility != Visibility::Hidden {
                original_visibility.insert(actor, *visibility);
                *visibility = Visibility::Hidden;
            }
        } else if let Some(previous_visibility) = original_visibility.remove(&actor) {
            if *visibility == Visibility::Hidden {
                *visibility = previous_visibility;
            }
        }
    }
    original_visibility.retain(|actor, _| actors.contains(*actor));
}

pub(crate) struct FadedMaterial {
    actor: Entity,
    original: Handle<ObjectMaterial>,
    faded: Handle<ObjectMaterial>,
}

pub(crate) fn stealth_model_opacity_system(
    view: StealthView,
    actors: Query<(ActorView, &StatusEffects, &CharacterModel)>,
    mut parts: Query<&mut Handle<ObjectMaterial>>,
    mut materials: ResMut<Assets<ObjectMaterial>>,
    mut faded_materials: Local<HashMap<Entity, FadedMaterial>>,
) {
    let viewer = view.viewer();
    let should_fade = |actor_view, effects: &StatusEffects| {
        effects.is_disguised()
            && viewer
                .as_ref()
                .is_some_and(|viewer| !concealed_from(viewer, actor_view))
    };

    faded_materials.retain(|part, material| {
        let Ok(mut handle) = parts.get_mut(*part) else {
            return false;
        };
        if *handle != material.faded {
            return false;
        }
        if actors
            .get(material.actor)
            .is_ok_and(|(view, effects, _)| should_fade(view, effects))
        {
            return true;
        }
        *handle = material.original.clone();
        false
    });

    for (view, effects, model) in &actors {
        if !should_fade(view, effects) {
            continue;
        }
        let (actor, ..) = view;
        for (_, (_, meshes)) in model.model_parts.iter() {
            for &part in meshes {
                if faded_materials.contains_key(&part) {
                    continue;
                }
                let Ok(mut handle) = parts.get_mut(part) else {
                    continue;
                };
                let Some(mut material) = materials.get(&handle).cloned() else {
                    continue;
                };
                material.opacity = 0.3;
                let faded = materials.add(material);
                faded_materials.insert(
                    part,
                    FadedMaterial {
                        actor,
                        original: handle.clone(),
                        faded: faded.clone(),
                    },
                );
                *handle = faded;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use bevy::prelude::{AddAsset, App, AssetPlugin, PostUpdate, TaskPoolPlugin, Update};
    use rose_data::{StatusEffectId, StatusEffectType};
    use rose_game_common::components::{ActiveStatusEffect, CharacterGender};

    use super::*;
    use crate::components::{CharacterModelPart, ClientEntityId, ClientEntityType};

    #[test]
    fn faction_teammates_can_see_stealth_in_pvp() {
        let player = Entity::from_raw(1);
        let other = Entity::from_raw(2);
        let client = ClientEntity::new(ClientEntityId(2), ClientEntityType::Character);
        let team = Team::with_unique_id(1);
        let viewer = AttackTargets {
            player,
            team: &team,
            clan: None,
            party: None,
            pvp_zone: true,
        };
        assert!(!concealed_from(&viewer, (other, &client, &team, None)));
        assert!(concealed_from(
            &viewer,
            (other, &client, &Team::with_unique_id(2), None)
        ));
    }

    #[test]
    fn stealth_hides_hostile_actors_and_fades_allied_models_until_cleared() {
        let mut app = App::new();
        app.add_plugins((TaskPoolPlugin::default(), AssetPlugin::default()))
            .add_asset::<ObjectMaterial>()
            .init_resource::<SelectedTarget>()
            .add_systems(Update, stealth_visibility_system)
            .add_systems(PostUpdate, stealth_model_opacity_system);
        let material = app
            .world
            .resource_mut::<Assets<ObjectMaterial>>()
            .add(ObjectMaterial::default());
        let local_mesh = app.world.spawn(material.clone()).id();
        let ally_mesh = app.world.spawn(material.clone()).id();
        let other_mesh = app.world.spawn(material.clone()).id();
        let mut status = StatusEffects::default();
        status.active[StatusEffectType::Disguise] = Some(ActiveStatusEffect {
            id: StatusEffectId::new(33).unwrap(),
            value: 0,
        });

        let mut spawn_actor = |id, kind, team, mesh| {
            let mut model = CharacterModel {
                gender: CharacterGender::Male,
                model_parts: Default::default(),
                action_motions: Default::default(),
            };
            model.model_parts[CharacterModelPart::Body].1.push(mesh);
            app.world
                .spawn((
                    ClientEntity::new(ClientEntityId(id), kind),
                    team,
                    status.clone(),
                    Visibility::Inherited,
                    model,
                ))
                .id()
        };
        let local = spawn_actor(
            1,
            ClientEntityType::Character,
            Team::default_character(),
            local_mesh,
        );
        let ally = spawn_actor(
            2,
            ClientEntityType::Character,
            Team::default_character(),
            ally_mesh,
        );
        let other = spawn_actor(
            3,
            ClientEntityType::Monster,
            Team::default_monster(),
            other_mesh,
        );
        app.world.entity_mut(local).insert(PlayerCharacter);
        app.world.entity_mut(other).insert(Visibility::Visible);
        *app.world.resource_mut::<SelectedTarget>() = SelectedTarget {
            selected: Some(other),
            hover: Some(other),
        };

        app.update();

        let visibility =
            |world: &bevy::prelude::World, entity| *world.get::<Visibility>(entity).unwrap();
        let opacity = |world: &bevy::prelude::World, mesh| {
            let handle = world.get::<Handle<ObjectMaterial>>(mesh).unwrap();
            world
                .resource::<Assets<ObjectMaterial>>()
                .get(handle)
                .unwrap()
                .opacity
        };
        assert_eq!(visibility(&app.world, local), Visibility::Inherited);
        assert_eq!(visibility(&app.world, ally), Visibility::Inherited);
        assert_eq!(visibility(&app.world, other), Visibility::Hidden);
        assert_eq!(opacity(&app.world, local_mesh), 0.3);
        assert_eq!(opacity(&app.world, ally_mesh), 0.3);
        assert_eq!(opacity(&app.world, other_mesh), 1.0);
        assert!(app.world.resource::<SelectedTarget>().selected.is_none());
        assert!(app.world.resource::<SelectedTarget>().hover.is_none());

        for actor in [local, ally, other] {
            *app.world.get_mut::<StatusEffects>(actor).unwrap() = StatusEffects::default();
        }
        app.update();

        assert_eq!(visibility(&app.world, other), Visibility::Visible);
        assert_eq!(
            app.world.get::<Handle<ObjectMaterial>>(local_mesh),
            Some(&material)
        );
    }
}
