//! Zone weather, server-driven seasonal snowfall and the authoritative summon HUD.

mod thunder;
mod weather;
mod weather_render;

use bevy::{pbr::FogSettings, prelude::*, transform::TransformSystem, window::PrimaryWindow};
use bevy_egui::{egui, EguiContext};
use rose_data::ZoneId;
use rose_game_common::messages::server::ServerMessage;
use rose_network_common::{Packet, PacketError, PacketReader};
use rose_network_irose::game_server_packets::{PacketServerUpdateSummonPoints, ServerPackets};

use super::RoseBrowserEvent;
use crate::{
    audio::OddioContext,
    client_catalogs::packaged_dungeon_maps,
    components::{ClientEntity, PlayerCharacter},
    events::LoadZoneEvent,
    render::ZoneLighting,
    resources::{AppState, ClientEntityList, CurrentZone, GameConnection, ZoneTime},
    rmlui::RmlUiPort,
    systems::character_select_system,
    ui::rose_style,
    zone_loader::ActiveDungeonLayout,
    Config, GameStages, UiSystemSets,
};
use thunder::Thunder;
use weather::{Catalog, Cycle, Frame, Kind, Mode, StormTime};
use weather_render::{Atmosphere, Precipitation, WeatherAssets, WeatherEmitter};

pub(super) fn decode_server(packet: &Packet) -> anyhow::Result<Option<ServerMessage>> {
    Ok(Some(match packet.command {
        command if command == ServerPackets::ZoneSnow as u16 => {
            // PacketServerZoneSnow in the fork only implements writing.
            anyhow::ensure!(packet.data.len() == 3, PacketError::InvalidPacket);
            let mut reader = PacketReader::from(packet);
            let zone_id = ZoneId::new(reader.read_u16()?).ok_or(PacketError::InvalidPacket)?;
            let enabled = match reader.read_u8()? {
                0 => false,
                1 => true,
                _ => return Err(PacketError::InvalidPacket.into()),
            };
            ServerMessage::ZoneSnow { zone_id, enabled }
        }
        command if command == ServerPackets::UpdateSummonPoints as u16 => {
            anyhow::ensure!(packet.data.len() == 8, PacketError::InvalidPacket);
            let PacketServerUpdateSummonPoints { current, maximum } = packet.try_into()?;
            ServerMessage::UpdateSummonPoints { current, maximum }
        }
        _ => return Ok(None),
    }))
}

pub(super) fn is_message(message: &ServerMessage) -> bool {
    matches!(
        message,
        ServerMessage::ZoneSnow { .. } | ServerMessage::UpdateSummonPoints { .. }
    )
}

/// Install once from the native feature plugin. Route `decode_server` and
/// `is_message` through the parent so both replies reach `RoseBrowserEvent`.
pub(super) fn install(app: &mut App) {
    app.init_resource::<ZoneEffects>()
        .init_resource::<StormTime>()
        .init_resource::<Atmosphere>()
        .add_systems(First, weather_render::restore_lighting)
        .add_systems(OnExit(AppState::Game), clear_session)
        .add_systems(
            Update,
            (
                receive_zone_effects
                    .after(character_select_system)
                    .before(UiSystemSets::Ui),
                draw_summon_gauge
                    .run_if(in_state(AppState::Game))
                    .in_set(UiSystemSets::Ui),
            ),
        )
        .add_systems(
            PostUpdate,
            (
                render_weather
                    .run_if(in_state(AppState::Game))
                    .after(GameStages::ZoneChangeFlush)
                    .before(TransformSystem::TransformPropagate),
                render_atmosphere.after(render_weather),
            ),
        );
}

#[derive(Default)]
struct WeatherVisit {
    mode: Option<Mode>,
    cycle: Cycle,
    precipitation: Precipitation,
    atmosphere: Option<(Frame, bool)>,
    thunder: Thunder,
}

impl WeatherVisit {
    fn set_mode(&mut self, commands: &mut Commands, mode: Option<Mode>) {
        if self.mode != mode {
            self.precipitation.clear_emitter(commands);
            *self = Self {
                mode,
                ..Self::default()
            };
        }
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
struct SummonGauge {
    current: u32,
    maximum: u32,
}

impl SummonGauge {
    fn visible_fraction(&self) -> Option<f32> {
        (self.current > 0).then(|| {
            if self.maximum == 0 {
                0.0
            } else {
                self.current.min(self.maximum) as f32 / self.maximum as f32
            }
        })
    }
}

#[derive(Default, Resource)]
struct ZoneEffects {
    zone: Option<ZoneId>,
    load_requested: bool,
    seasonal_snow: bool,
    weather: WeatherVisit,
    summon: SummonGauge,
}

impl ZoneEffects {
    fn reset(&mut self, commands: &mut Commands) {
        self.weather.set_mode(commands, None);
        *self = Self::default();
    }

    fn joined_player(
        &self,
        entities: &ClientEntityList,
        loaded: Option<&CurrentZone>,
    ) -> Option<Entity> {
        let loaded = loaded?;
        if self.load_requested || self.zone != Some(loaded.id) {
            return None;
        }
        entities.player_entity
    }
}

fn clear_session(mut commands: Commands, mut effects: ResMut<ZoneEffects>) {
    effects.reset(&mut commands);
}

fn receive_zone_effects(
    mut commands: Commands,
    mut effects: ResMut<ZoneEffects>,
    mut messages: EventReader<RoseBrowserEvent>,
    mut loads: EventReader<LoadZoneEvent>,
    app_state: Res<State<AppState>>,
    connection: Option<Res<GameConnection>>,
    entities: Res<ClientEntityList>,
) {
    let load_requested = loads.iter().last().is_some();
    let Some(connection) = connection.filter(|_| {
        matches!(
            app_state.get(),
            AppState::Game | AppState::GameCharacterSelect
        )
    }) else {
        effects.reset(&mut commands);
        messages.clear();
        return;
    };
    // The resource is replaced on a new game connection, including reconnects without a gap.
    if connection.is_changed() {
        effects.reset(&mut commands);
    }

    effects.load_requested = load_requested;
    if load_requested || entities.zone_id != effects.zone {
        // A reload of the same zone starts a new visit too.
        effects.seasonal_snow = false;
        effects.weather.set_mode(&mut commands, None);
        effects.zone = entities.zone_id;
    }

    for RoseBrowserEvent(message) in messages.iter() {
        match *message {
            ServerMessage::ZoneSnow { zone_id, enabled }
                if !load_requested && effects.zone == Some(zone_id) =>
            {
                // A matching packet can arrive before the player finishes joining.
                effects.seasonal_snow = enabled;
            }
            ServerMessage::UpdateSummonPoints { current, maximum } => {
                // The server sends changes, not a new snapshot on every zone join.
                effects.summon = SummonGauge { current, maximum };
            }
            _ => {}
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn render_weather(
    mut commands: Commands,
    mut effects: ResMut<ZoneEffects>,
    entities: Res<ClientEntityList>,
    loaded: Option<Res<CurrentZone>>,
    dungeon: Option<Res<ActiveDungeonLayout>>,
    players: Query<&Transform, (With<PlayerCharacter>, With<ClientEntity>)>,
    mut emitters: Query<&mut Transform, (With<WeatherEmitter>, Without<PlayerCharacter>)>,
    mut assets: WeatherAssets,
    mut catalog: Local<Option<Catalog>>,
    config: Option<Res<Config>>,
    (time, storm_time): (Res<Time>, Res<StormTime>),
    mut audio: Option<ResMut<OddioContext>>,
) {
    let Some(zone) = effects.zone else { return };
    let instance = dungeon.is_some_and(|layout| layout.zone_id == zone);
    // Left removes the layout before the exit teleport; that map is not an overworld visit.
    let instance_zone =
        instance || packaged_dungeon_maps().is_ok_and(|maps| maps.contains_key(&zone.get()));
    if instance_zone {
        effects.seasonal_snow = false;
    }

    let Some(position) = effects
        .joined_player(&entities, loaded.as_deref())
        .and_then(|entity| players.get(entity).ok())
        .map(|player| player.translation)
        .filter(|position| position.is_finite())
    else {
        effects.weather.set_mode(&mut commands, None);
        return;
    };

    let config = config.as_deref();
    let immersive = config.is_some_and(|config| config.graphics.immersive_weather_enabled);
    let mode = if instance_zone {
        // Instance themes only participate in immersive mode; no seasonal override.
        if instance && immersive {
            weather::instance_kind(zone).map(Mode::Immersive)
        } else {
            None
        }
    } else if effects.seasonal_snow {
        Some(Mode::SeasonalSnow)
    } else {
        config.and_then(|config| {
            catalog
                .get_or_insert_with(|| Catalog::load(config.filesystem.client_assets()))
                .world_mode(zone, immersive, &assets.vfs.vfs)
        })
    };
    let weather = &mut effects.weather;
    weather.set_mode(&mut commands, mode);
    let Some(mode) = mode else { return };
    let delta = time.raw_delta_seconds();
    let lightning = config.is_some_and(|config| config.graphics.weather_lightning_enabled);
    let frame = weather.cycle.sample(mode, delta, &storm_time, lightning);
    weather.atmosphere =
        (matches!(mode, Mode::Immersive(_)) && frame.amount > 0.0).then_some((frame, instance));
    weather.precipitation.update(
        &mut commands,
        &mut emitters,
        &mut assets,
        position,
        mode.kind(),
        frame.amount,
        delta,
    );
    if mode == Mode::Immersive(Kind::Rain) {
        weather
            .thunder
            .update(frame.thunder, config, audio.as_deref_mut());
    }
}

fn render_atmosphere(
    mut commands: Commands,
    effects: Res<ZoneEffects>,
    mut atmosphere: ResMut<Atmosphere>,
    mut lighting: Option<ResMut<ZoneLighting>>,
    time: Option<Res<ZoneTime>>,
    mut cameras: Query<(Entity, Option<&mut FogSettings>), With<Camera3d>>,
) {
    atmosphere.update(
        &mut commands,
        effects.weather.atmosphere,
        lighting.as_deref_mut(),
        time.as_deref(),
        &mut cameras,
    );
}

fn draw_summon_gauge(
    effects: Res<ZoneEffects>,
    entities: Res<ClientEntityList>,
    loaded: Option<Res<CurrentZone>>,
    players: Query<(), (With<PlayerCharacter>, With<ClientEntity>)>,
    mut egui: Query<&mut EguiContext, With<PrimaryWindow>>,
    rml_ui: Option<ResMut<RmlUiPort>>,
) {
    let fraction = effects.summon.visible_fraction().filter(|_| {
        effects
            .joined_player(&entities, loaded.as_deref())
            .is_some_and(|entity| players.contains(entity))
    });
    let SummonGauge { current, maximum } = effects.summon;
    if let Some(ui) = rml_ui.filter(|ui| ui.hud.ready) {
        let hud = &mut ui.into_inner().hud;
        hud.set_class("hud-summon", "hud-hidden", fraction.is_none());
        if fraction.is_some() {
            hud.set_text(
                "hud-summon-label",
                format!("Summoning Gauge: {current} / {maximum}"),
            );
            hud.set_meter("hud-summon", current.into(), maximum.into());
        }
        return;
    }
    let Some(fraction) = fraction else {
        return;
    };
    let Ok(mut ctx) = egui.get_single_mut() else {
        return;
    };
    egui::Area::new(egui::Id::new("native_summon_gauge"))
        .anchor(egui::Align2::LEFT_TOP, [10.0, 105.0])
        .interactable(false)
        .show(ctx.get_mut(), |ui| {
            rose_style::panel().show(ui, |ui| {
                ui.label(format!(
                    "Summoning Gauge: {} / {}",
                    effects.summon.current, effects.summon.maximum
                ));
                ui.add(egui::ProgressBar::new(fraction).desired_width(200.0));
            });
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        components::{ClientEntityType, ParticleSequence},
        render::{EffectMeshMaterial, ParticleMaterial, ParticleRenderData},
        resources::VfsResource,
        vfs_asset_io::VfsAssetIo,
    };
    use bevy::{render::mesh::PrimitiveTopology, time::TimeUpdateStrategy};
    use rose_file_readers::{
        HostFilesystemDevice, VfsError, VfsFile, VfsPath, VirtualFilesystem,
        VirtualFilesystemDevice,
    };
    use rose_game_common::messages::ClientEntityId;
    use rose_network_irose::game_server_packets::PacketServerZoneSnow;
    use std::{path::Path, sync::Arc, time::Duration};

    fn zone(id: u16) -> ZoneId {
        ZoneId::new(id).unwrap()
    }

    #[test]
    fn fork_packets_decode_only_the_exact_payloads() {
        for (zone_id, enabled, bytes) in [
            (zone(0x1234), true, [0x34, 0x12, 1]),
            (zone(2), false, [2, 0, 0]),
        ] {
            let packet = Packet::from(&PacketServerZoneSnow { zone_id, enabled });
            assert_eq!(packet.command, 0x7fa);
            assert_eq!(packet.data.as_ref(), bytes);
            let message = decode_server(&packet).unwrap().unwrap();
            assert!(is_message(&message));
            assert!(
                matches!(message, ServerMessage::ZoneSnow { zone_id: id, enabled: on }
                if id == zone_id && on == enabled)
            );
        }

        let packet = Packet::from(&PacketServerUpdateSummonPoints {
            current: 0xfedc_ba98,
            maximum: 0x1234_5678,
        });
        assert_eq!(packet.command, 0x70f);
        assert_eq!(
            packet.data.as_ref(),
            [0x98, 0xba, 0xdc, 0xfe, 0x78, 0x56, 0x34, 0x12]
        );
        let message = decode_server(&packet).unwrap().unwrap();
        assert!(is_message(&message));
        assert!(matches!(
            message,
            ServerMessage::UpdateSummonPoints {
                current: 0xfedc_ba98,
                maximum: 0x1234_5678
            }
        ));

        for (command, valid) in [(0x7fa, &[2, 0, 1][..]), (0x70f, packet.data.as_ref())] {
            for len in 0..valid.len() {
                assert!(decode_server(&Packet {
                    command,
                    data: valid[..len].to_vec().into()
                })
                .is_err());
            }
            let mut extra = valid.to_vec();
            extra.push(0);
            assert!(decode_server(&Packet {
                command,
                data: extra.into()
            })
            .is_err());
        }
        for invalid in [[0, 0, 1], [2, 0, 2]] {
            assert!(decode_server(&Packet {
                command: 0x7fa,
                data: invalid.to_vec().into()
            })
            .is_err());
        }
        assert!(decode_server(&Packet {
            command: 0x70d,
            data: Default::default()
        })
        .unwrap()
        .is_none());
    }

    const SNOW_EFFECT: &str = "3DDATA/EFFECT/_SNOW_01.EFT";
    const TEST_PTL: &str = "SNOW_TEST.PTL";

    struct TestSnowFiles(Vec<u8>);

    impl TestSnowFiles {
        fn new() -> Self {
            // Minimal EFT with one PTL child; no animation, meshes or textures.
            let mut eft = [0, 0, 0, 0, 1, 0, 0, 0, TEST_PTL.len() as u32]
                .into_iter()
                .flat_map(u32::to_le_bytes)
                .collect::<Vec<_>>();
            eft.extend(TEST_PTL.as_bytes());
            eft.extend([0; 56]);
            Self(eft)
        }
    }

    impl VirtualFilesystemDevice for TestSnowFiles {
        fn open_file(&self, path: &VfsPath) -> anyhow::Result<VfsFile<'_>> {
            if path.path() == Path::new(SNOW_EFFECT) {
                Ok(VfsFile::View(&self.0))
            } else if path.path() == Path::new(TEST_PTL) {
                Ok(VfsFile::View(&[0; 4]))
            } else {
                Err(VfsError::FileNotFound(path.path().into()).into())
            }
        }

        fn exists(&self, path: &VfsPath) -> bool {
            matches!(path.path().to_str(), Some(SNOW_EFFECT | TEST_PTL))
        }
    }

    fn connect(app: &mut App) {
        let (client_message_tx, _) = tokio::sync::mpsc::unbounded_channel();
        let (_, server_message_rx) = crossbeam_channel::unbounded();
        app.insert_resource(GameConnection {
            client_message_tx,
            server_message_rx,
        });
    }

    fn headless(device: impl VirtualFilesystemDevice + Send + Sync + 'static) -> App {
        let vfs = Arc::new(VirtualFilesystem::new(vec![Box::new(device)]));
        let mut app = App::new();
        app.insert_resource(AssetServer::new(VfsAssetIo::new(vfs.clone())))
            .insert_resource(VfsResource { vfs })
            .add_plugins((MinimalPlugins, AssetPlugin::default(), TransformPlugin))
            .add_asset::<ParticleMaterial>()
            .add_asset::<EffectMeshMaterial>()
            .add_asset::<Mesh>()
            .add_asset::<StandardMaterial>()
            .init_resource::<ZoneLighting>()
            .add_state::<AppState>()
            .insert_resource(State::new(AppState::Game))
            .init_resource::<ClientEntityList>()
            .add_event::<RoseBrowserEvent>()
            .add_event::<LoadZoneEvent>();
        connect(&mut app);
        install(&mut app);
        app
    }

    fn prepare_zone(app: &mut App, id: ZoneId) {
        app.world.resource_mut::<ClientEntityList>().zone_id = Some(id);
        app.insert_resource(CurrentZone {
            id,
            handle: Handle::default(),
        });
    }

    fn avatar(app: &mut App) -> Entity {
        let player = app
            .world
            .spawn((
                PlayerCharacter,
                Transform::from_xyz(5200.0, 6.0, -5300.0).with_rotation(Quat::from_rotation_y(1.0)),
            ))
            .id();
        app.world.resource_mut::<ClientEntityList>().player_entity = Some(player);
        player
    }

    fn join(app: &mut App, player: Entity) {
        app.world.entity_mut(player).insert(ClientEntity::new(
            ClientEntityId(1),
            ClientEntityType::Character,
        ));
    }

    fn snow(app: &mut App, zone_id: ZoneId, enabled: bool) {
        app.world
            .send_event(RoseBrowserEvent(ServerMessage::ZoneSnow {
                zone_id,
                enabled,
            }));
    }

    fn emitter(app: &mut App) -> Option<Entity> {
        let mut roots = app.world.query_filtered::<Entity, With<WeatherEmitter>>();
        let mut roots = roots.iter(&app.world);
        let first = roots.next();
        assert!(roots.next().is_none(), "only one emitter per visit");
        first
    }

    #[test]
    fn snow_waits_for_join_and_ignores_other_zones() {
        let mut app = headless(TestSnowFiles::new());
        let here = zone(17);
        prepare_zone(&mut app, here);
        snow(&mut app, zone(2), true);
        app.update();
        assert!(!app.world.resource::<ZoneEffects>().seasonal_snow);

        snow(&mut app, here, true);
        app.update();
        assert!(emitter(&mut app).is_none());
        let player = avatar(&mut app);
        join(&mut app, player);
        app.update();
        let root = emitter(&mut app).unwrap();
        let child = app.world.get::<Children>(root).unwrap()[0];

        let next = Vec3::new(5220.0, 7.0, -5310.0);
        app.world.get_mut::<Transform>(player).unwrap().translation = next;
        let actor = *app.world.get::<Transform>(player).unwrap();
        snow(&mut app, here, true);
        snow(&mut app, zone(2), false);
        app.update();
        assert_eq!(emitter(&mut app), Some(root));
        assert_eq!(
            *app.world.get::<Transform>(root).unwrap(),
            Transform::from_translation(next)
        );
        assert_eq!(*app.world.get::<Transform>(player).unwrap(), actor);

        snow(&mut app, here, false);
        app.update();
        assert!(emitter(&mut app).is_none());
        assert!(app.world.get_entity(child).is_none());
    }

    #[test]
    fn reload_instances_and_session_changes_clear_snow() {
        let mut app = headless(TestSnowFiles::new());
        let here = zone(17);
        prepare_zone(&mut app, here);
        let player = avatar(&mut app);
        join(&mut app, player);
        snow(&mut app, here, true);
        app.update();
        assert!(emitter(&mut app).is_some());

        app.world.send_event(LoadZoneEvent::new(here));
        snow(&mut app, here, true); // Same-frame reply from the previous visit.
        app.update();
        assert!(emitter(&mut app).is_none());
        app.insert_resource(ActiveDungeonLayout {
            zone_id: here,
            dungeon_id: 1,
            layout: Default::default(),
        });
        snow(&mut app, here, true);
        app.update();
        assert!(emitter(&mut app).is_none());

        app.world.remove_resource::<ActiveDungeonLayout>();
        snow(&mut app, here, true);
        app.update();
        assert!(emitter(&mut app).is_some());
        let next_zone = zone(18);
        prepare_zone(&mut app, next_zone);
        app.update();
        assert!(emitter(&mut app).is_none());

        snow(&mut app, next_zone, true);
        app.update();
        assert!(emitter(&mut app).is_some());
        connect(&mut app); // Direct replacement, no frame without a GameConnection.
        app.update();
        assert!(emitter(&mut app).is_none());

        snow(&mut app, next_zone, true);
        app.update();
        assert!(emitter(&mut app).is_some());
        app.world
            .resource_mut::<NextState<AppState>>()
            .set(AppState::GameCharacterSelect);
        app.update();
        assert!(emitter(&mut app).is_none());
    }

    #[test]
    fn summon_gauge_hides_at_zero_and_clears_on_disconnect() {
        let mut app = headless(TestSnowFiles::new());
        let here = zone(17);
        prepare_zone(&mut app, here);
        let player = avatar(&mut app);
        join(&mut app, player);
        for (current, maximum, fill) in [
            (0, 12, None),
            (3, 12, Some(0.25)),
            (u32::MAX, 12, Some(1.0)),
            (3, 0, Some(0.0)),
        ] {
            app.world
                .send_event(RoseBrowserEvent(ServerMessage::UpdateSummonPoints {
                    current,
                    maximum,
                }));
            app.update();
            let gauge = &app.world.resource::<ZoneEffects>().summon;
            assert_eq!(*gauge, SummonGauge { current, maximum });
            assert_eq!(gauge.visible_fraction(), fill);
        }

        app.world.send_event(LoadZoneEvent::new(here));
        app.update();
        let effects = app.world.resource::<ZoneEffects>();
        assert!(effects
            .joined_player(
                app.world.resource::<ClientEntityList>(),
                app.world.get_resource::<CurrentZone>(),
            )
            .is_none());
        assert_eq!(effects.summon.current, 3);

        app.world.remove_resource::<GameConnection>();
        app.update();
        assert_eq!(
            app.world.resource::<ZoneEffects>().summon,
            SummonGauge::default()
        );
    }

    fn configure_weather(app: &mut App) {
        let mut config = Config::default();
        config.filesystem.client_catalogs =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../rosebrowser/content");
        app.insert_resource(config);
    }

    fn preferences(app: &mut App, immersive: bool, flashes: bool) {
        let mut config = app.world.resource_mut::<Config>();
        config.graphics.immersive_weather_enabled = immersive;
        config.graphics.weather_lightning_enabled = flashes;
    }

    fn mode(app: &App) -> Option<Mode> {
        app.world.resource::<ZoneEffects>().weather.mode
    }

    #[test]
    fn rain_and_flashes_are_separate_live_options_and_lighting_is_restored() {
        let mut app = headless(TestSnowFiles::new());
        configure_weather(&mut app);
        app.insert_resource(StormTime(|| Duration::from_millis(13_080)));
        prepare_zone(&mut app, zone(2));
        let player = avatar(&mut app);
        let base_fog = app.world.resource::<ZoneLighting>().fog_color;
        let base_light = app.world.resource::<ZoneLighting>().map_ambient_color;
        join(&mut app, player);

        preferences(&mut app, false, true);
        app.update();
        assert_eq!(mode(&app), None);
        assert!(emitter(&mut app).is_none());
        assert_eq!(
            app.world.resource::<ZoneLighting>().map_ambient_color,
            base_light
        );

        preferences(&mut app, true, false);
        app.update();
        assert_eq!(mode(&app), Some(Mode::Immersive(Kind::Rain)));
        let rain = emitter(&mut app).unwrap();
        let mesh = app.world.get::<Handle<Mesh>>(rain).unwrap();
        let mesh = app.world.resource::<Assets<Mesh>>().get(mesh).unwrap();
        assert_eq!(mesh.primitive_topology(), PrimitiveTopology::LineList);
        assert_eq!(mesh.count_vertices(), 384 * 2);
        let light = app.world.resource::<ZoneLighting>();
        let storm_fog = light.fog_color;
        let storm_light = light.map_ambient_color;
        assert_eq!(storm_light, base_light * 0.7);
        assert!(light.fog_density > 0.0018);

        preferences(&mut app, true, true);
        app.update();
        assert_eq!(emitter(&mut app), Some(rain));
        let light = app.world.resource::<ZoneLighting>();
        assert!(light.map_ambient_color.x > storm_light.x);
        assert!(light.fog_color.x > storm_fog.x);

        preferences(&mut app, true, false);
        app.update();
        assert_eq!(emitter(&mut app), Some(rain));
        let light = app.world.resource::<ZoneLighting>();
        assert_eq!(light.map_ambient_color, storm_light);
        assert_eq!(light.fog_color, storm_fog);

        let next = Vec3::new(5210.0, 3.0, -5310.0);
        app.world.get_mut::<Transform>(player).unwrap().translation = next;
        app.insert_resource(StormTime(|| Duration::from_secs(55)));
        app.update();
        assert_eq!(emitter(&mut app), Some(rain));
        assert_eq!(app.world.get::<Transform>(rain).unwrap().translation, next);
        let mesh = app.world.get::<Handle<Mesh>>(rain).unwrap();
        assert_eq!(
            app.world
                .resource::<Assets<Mesh>>()
                .get(mesh)
                .unwrap()
                .count_vertices(),
            384
        );

        app.insert_resource(StormTime(|| Duration::from_secs(62)));
        app.update();
        assert!(emitter(&mut app).is_none());
        assert_eq!(app.world.resource::<ZoneLighting>().fog_color, base_fog);

        app.insert_resource(StormTime(|| Duration::from_millis(10_813_080)));
        app.update();
        assert!(emitter(&mut app).is_some());
        app.world.remove_resource::<GameConnection>();
        app.update();
        assert!(emitter(&mut app).is_none());
        let light = app.world.resource::<ZoneLighting>();
        assert_eq!(light.map_ambient_color, base_light);
        assert_eq!(light.fog_color, base_fog);
    }

    #[test]
    fn thunder_plays_with_flashes_off_and_stops_when_weather_is_disabled() {
        let mut app = headless(TestSnowFiles::new());
        configure_weather(&mut app);
        preferences(&mut app, true, false);
        let (mixer, output) = oddio::split(oddio::Mixer::new());
        let (spatial, _) = oddio::split(oddio::SpatialScene::new());
        app.insert_resource(OddioContext {
            mixer,
            spatial,
            sample_rate: 24_000,
        });
        app.insert_resource(StormTime(|| Duration::from_secs(13)));
        prepare_zone(&mut app, zone(2));
        let player = avatar(&mut app);
        join(&mut app, player);
        app.update();
        let mut samples = [[0.0; 2]; 512];
        oddio::run(&output, 24_000, &mut samples);
        assert!(samples.iter().all(|sample| *sample == [0.0; 2]));

        app.insert_resource(StormTime(|| Duration::from_secs(14)));
        app.update();
        oddio::run(&output, 24_000, &mut samples);
        assert!(samples.iter().any(|sample| sample[0].abs() > 0.00001));
        assert_eq!(
            app.world.resource::<ZoneLighting>().map_ambient_color,
            Vec3::splat(0.7)
        );

        preferences(&mut app, false, false);
        app.update();
        assert!(emitter(&mut app).is_none());
        oddio::run(&output, 24_000, &mut samples);
        assert!(samples.iter().all(|sample| *sample == [0.0; 2]));
    }

    #[test]
    fn seasonal_snow_replaces_local_weather_and_clearing_it_resumes_the_storm() {
        let mut app = headless(TestSnowFiles::new());
        configure_weather(&mut app);
        app.insert_resource(StormTime(|| Duration::from_millis(13_080)));
        preferences(&mut app, true, true);
        let here = zone(2);
        prepare_zone(&mut app, here);
        let player = avatar(&mut app);
        app.update();
        assert!(emitter(&mut app).is_none());
        join(&mut app, player);
        app.update();
        assert_eq!(mode(&app), Some(Mode::Immersive(Kind::Rain)));
        let rain = emitter(&mut app).unwrap();

        snow(&mut app, here, true);
        app.update();
        assert_eq!(mode(&app), Some(Mode::SeasonalSnow));
        assert!(app.world.get_entity(rain).is_none());
        let seasonal = emitter(&mut app).unwrap();
        assert!(app.world.get::<Handle<Mesh>>(seasonal).is_none());
        assert_eq!(
            app.world.resource::<ZoneLighting>().map_ambient_color,
            Vec3::ONE
        );

        preferences(&mut app, false, false);
        app.update();
        assert_eq!(emitter(&mut app), Some(seasonal));
        preferences(&mut app, true, false);
        snow(&mut app, here, false);
        app.update();
        assert_eq!(mode(&app), Some(Mode::Immersive(Kind::Rain)));
        assert!(app.world.get_entity(seasonal).is_none());
        assert!(emitter(&mut app).is_some());
    }

    #[test]
    fn classic_snow_remains_with_options_off_and_never_stacks_with_other_snow() {
        let mut app = headless(TestSnowFiles::new());
        configure_weather(&mut app);
        app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::ZERO));
        let here = zone(38); // Santa Planet is both a classic and a seasonal snow zone.
        prepare_zone(&mut app, here);
        let player = avatar(&mut app);
        join(&mut app, player);
        app.update();
        assert_eq!(mode(&app), Some(Mode::Classic(Kind::Snow)));
        let classic = emitter(&mut app).unwrap();

        preferences(&mut app, true, true);
        app.update();
        assert_eq!(mode(&app), Some(Mode::Immersive(Kind::Snow)));
        assert!(emitter(&mut app).is_none(), "immersive EFT starts dry");
        app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs(12)));
        app.update();
        let immersive = emitter(&mut app).unwrap();
        assert!(app.world.get_entity(classic).is_none());

        snow(&mut app, here, true);
        app.update();
        assert_eq!(mode(&app), Some(Mode::SeasonalSnow));
        assert!(app.world.get_entity(immersive).is_none());
        assert!(emitter(&mut app).is_some());

        preferences(&mut app, false, false);
        snow(&mut app, here, false);
        app.update();
        assert_eq!(mode(&app), Some(Mode::Classic(Kind::Snow)));
        assert!(emitter(&mut app).is_some());
    }

    #[test]
    fn outdoor_instance_weather_ignores_seasonal_snow_and_restores_camera_fog_on_leave() {
        let mut app = headless(TestSnowFiles::new());
        configure_weather(&mut app);
        app.insert_resource(StormTime(|| Duration::from_secs(12)));
        let here = zone(301); // Junon sky, grove vista.
        prepare_zone(&mut app, here);
        app.insert_resource(ActiveDungeonLayout {
            zone_id: here,
            dungeon_id: 1,
            layout: Default::default(),
        });
        let fog = FogSettings {
            color: Color::GREEN,
            ..Default::default()
        };
        let camera = app.world.spawn((Camera3d::default(), fog)).id();
        let player = avatar(&mut app);
        join(&mut app, player);
        snow(&mut app, here, true);
        app.update();
        assert_eq!(mode(&app), None);
        assert!(emitter(&mut app).is_none());

        preferences(&mut app, true, true);
        snow(&mut app, here, true);
        app.update();
        assert_eq!(mode(&app), Some(Mode::Immersive(Kind::Rain)));
        assert!(emitter(&mut app).is_some());
        let fog = app.world.get::<FogSettings>(camera).unwrap();
        assert_ne!(fog.color, Color::GREEN);
        assert!(matches!(&fog.falloff, bevy::pbr::FogFalloff::Linear { end, .. } if *end == 50.0));

        app.world.remove_resource::<ActiveDungeonLayout>(); // Left can precede teleport.
        app.update();
        assert_eq!(mode(&app), None);
        assert!(emitter(&mut app).is_none());
        assert_eq!(
            app.world.get::<FogSettings>(camera).unwrap().color,
            Color::GREEN
        );
        assert_eq!(
            app.world.resource::<ZoneLighting>().map_ambient_color,
            Vec3::ONE
        );
    }

    #[test]
    #[ignore = "requires the extracted ROSE assets under rosebrowser/client/data"]
    fn original_snow_emitter_is_batched_headless() {
        let data = Path::new(env!("CARGO_MANIFEST_DIR")).join("../rosebrowser/client/data");
        let mut app = headless(HostFilesystemDevice::new(data));
        let here = zone(2);
        prepare_zone(&mut app, here);
        let player = avatar(&mut app);
        join(&mut app, player);
        snow(&mut app, here, true);
        app.update();
        assert!(emitter(&mut app).is_some());
        let mut particles = app
            .world
            .query::<(&ParticleSequence, &ParticleRenderData)>();
        let (sequence, _) = particles.single(&app.world);
        assert_eq!(sequence.num_loops, 0);
        assert_eq!(sequence.num_particles, 500);
        snow(&mut app, here, false);
        app.update();
        assert_eq!(particles.iter(&app.world).count(), 0);
    }
}
