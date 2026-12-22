//! Ground-only rendering of the server's dungeon and trial warnings.

use std::{f32::consts::TAU, time::Duration};

use bevy::prelude::*;
use rose_data::ZoneId;
use rose_game_common::messages::{
    dungeon::{DungeonServerMessage, Telegraph, TelegraphKind, TelegraphShape},
    server::ServerMessage,
    ClientEntityId,
};

use super::RoseBrowserEvent;
use crate::{
    components::Position,
    events::LoadZoneEvent,
    resources::{AppState, ClientEntityList, CurrentZone, GameConnection},
    zone_loader::ActiveDungeonLayout,
};

const CM_PER_METRE: f32 = 100.0;
const MAX_ACTIVE: usize = 64;
const ROUND_SEGMENTS: usize = 48;
const RECTANGLE_SEGMENTS: usize = 12;
const LINGER_FADE: Duration = Duration::from_millis(600);

pub(super) fn install(app: &mut App) {
    // After Update applies the zone loader's commands and moves the actors.
    app.init_resource::<DungeonVisuals>()
        .add_systems(PostUpdate, (sync_telegraphs, draw_telegraphs).chain());
}

#[derive(Default, Resource)]
struct DungeonVisuals {
    visit: Option<(ZoneId, u16)>,
    left: bool,
    active: Vec<ActiveTelegraph>,
}

fn sync_telegraphs(
    mut visuals: ResMut<DungeonVisuals>,
    mut messages: EventReader<RoseBrowserEvent>,
    mut loads: EventReader<LoadZoneEvent>,
    state: Res<State<AppState>>,
    connection: Option<Res<GameConnection>>,
    zone: Option<Res<CurrentZone>>,
    layout: Option<Res<ActiveDungeonLayout>>,
    entities: Res<ClientEntityList>,
    positions: Query<&Position>,
    time: Res<Time>,
) {
    // A load request invalidates even a visit to the same zone ID. A telegraph
    // carries no zone ID, so ignore queued warnings until the new map is active.
    let loading = loads.iter().last().is_some();
    let visit = match (zone, layout) {
        (Some(zone), Some(layout))
            if !loading
                && *state.get() == AppState::Game
                && connection.is_some()
                && entities.zone_id == Some(zone.id)
                && layout.zone_id == zone.id =>
        {
            Some((zone.id, layout.dungeon_id))
        }
        _ => None,
    };
    if visit != visuals.visit || connection.is_some_and(|connection| connection.is_changed()) {
        *visuals = DungeonVisuals { visit, ..default() };
    }
    if visit.is_none() {
        messages.clear();
        return;
    }

    let now = time.raw_elapsed();
    visuals.active.retain(|entry| now < entry.expires_at);
    // A join snapshot sends Clear followed by the remaining casts and pools.
    for RoseBrowserEvent(message) in messages.iter() {
        match message {
            ServerMessage::Dungeon(DungeonServerMessage::Telegraph(packet)) if !visuals.left => {
                visuals.active.retain(|entry| entry.id != packet.id);
                if let Some(entry) = ActiveTelegraph::new(packet, now) {
                    if visuals.active.len() == MAX_ACTIVE {
                        visuals.active.remove(0);
                    }
                    visuals.active.push(entry);
                }
            }
            ServerMessage::Dungeon(DungeonServerMessage::TelegraphClear) => visuals.active.clear(),
            ServerMessage::Dungeon(DungeonServerMessage::Left) => {
                visuals.active.clear();
                visuals.left = true;
            }
            _ => {}
        }
    }

    for entry in &mut visuals.active {
        entry.track(now, &entities, &positions);
    }
}

fn draw_telegraphs(visuals: Res<DungeonVisuals>, time: Res<Time>, mut gizmos: Gizmos) {
    for entry in &visuals.active {
        entry.draw(time.raw_elapsed(), &mut gizmos);
    }
}

#[derive(Clone, Copy)]
enum FollowTarget {
    Pending(ClientEntityId),
    Bound(Entity),
}

struct ActiveTelegraph {
    id: u16,
    center: Vec3,
    follow: Option<FollowTarget>,
    started_at: Duration,
    resolves_at: Duration,
    expires_at: Duration,
    footprint: Footprint,
    fill: Color,
    edge: Color,
}

impl ActiveTelegraph {
    fn new(packet: &Telegraph, now: Duration) -> Option<Self> {
        let center = ground_point_cm(packet.x, packet.y);
        let resolves_at = now + Duration::from_millis(packet.duration_ms.into());
        let expires_at = resolves_at + Duration::from_millis(packet.linger_ms.into());
        if !center.is_finite() || expires_at == now {
            return None;
        }
        let (fill, edge) = palette(packet.kind, packet.color);
        Some(Self {
            id: packet.id,
            center,
            follow: packet.follow.map(FollowTarget::Pending),
            started_at: now,
            resolves_at,
            expires_at,
            footprint: Footprint::new(packet)?,
            fill,
            edge,
        })
    }

    fn track(&mut self, now: Duration, entities: &ClientEntityList, positions: &Query<&Position>) {
        if now >= self.resolves_at {
            return; // A lingering pool stays at the last known point.
        }
        let entity = match self.follow {
            Some(FollowTarget::Pending(id)) => {
                entities.client_entities.get(id.0).copied().flatten()
            }
            Some(FollowTarget::Bound(entity)) => Some(entity),
            None => None,
        };
        if let Some(entity) = entity {
            if let Ok(position) = positions.get(entity) {
                // Bind to the ECS entity once visible; a recycled server ID must not move this cast.
                self.follow = Some(FollowTarget::Bound(entity));
                let center = ground_point_cm(position.x, position.y);
                if center.is_finite() {
                    self.center = center;
                }
            }
        }
    }

    fn phase(&self, now: Duration) -> (f32, f32) {
        if now >= self.resolves_at {
            let remaining = self.expires_at.saturating_sub(now).as_secs_f32();
            (1.0, (remaining / LINGER_FADE.as_secs_f32()).min(1.0))
        } else {
            let duration = (self.resolves_at - self.started_at).as_secs_f32();
            (
                now.saturating_sub(self.started_at).as_secs_f32() / duration,
                1.0,
            )
        }
    }

    fn draw(&self, now: Duration, gizmos: &mut Gizmos) {
        let (progress, fade) = self.phase(now);
        let Footprint {
            spans,
            near_edge,
            close_sides,
        } = &self.footprint;
        let outline = self.center + Vec3::Y * 0.19;
        let edge = self.edge.with_a(0.85 * fade);
        gizmos.linestrip(spans.iter().map(|span| outline + span[1]), edge);
        if *near_edge {
            gizmos.linestrip(spans.iter().map(|span| outline + span[0]), edge);
        }
        if *close_sides {
            for &[near, far] in [&spans[0], &spans[spans.len() - 1]] {
                gizmos.line(outline + near, outline + far, edge);
            }
        }
        if progress > 0.0 {
            // Gizmos are lines: hatch only the part swept by the advancing edge.
            let base = self.center + Vec3::Y * 0.17;
            let fill = self.fill.with_a(0.55 * fade);
            for &[near, far] in spans.iter().skip(1).step_by(2) {
                gizmos.line(base + near, base + near.lerp(far, progress), fill);
            }
            if progress < 1.0 {
                gizmos.linestrip(
                    spans
                        .iter()
                        .map(|&[near, far]| base + near.lerp(far, progress)),
                    edge,
                );
            }
        }
    }
}

fn ground_point_cm(x: f32, y: f32) -> Vec3 {
    // Absolute server cm already include the arena origin. The native floor
    // of the bound dungeon map is at Y=0, with server +Y pointing towards -Z.
    Vec3::new(x, 0.0, -y) / CM_PER_METRE
}

fn heading(angle: f32) -> Vec3 {
    let (sin, cos) = angle.sin_cos();
    Vec3::new(cos, 0.0, -sin)
}

struct Footprint {
    // Cached local metre offsets, from the cast origin/inner edge to its far edge.
    spans: Vec<[Vec3; 2]>,
    near_edge: bool,
    close_sides: bool,
}

impl Footprint {
    fn new(packet: &Telegraph) -> Option<Self> {
        let radius = packet.radius / CM_PER_METRE;
        if !radius.is_finite() || radius <= 0.0 {
            return None;
        }
        if packet.shape == TelegraphShape::Rectangle {
            let width = packet.inner / CM_PER_METRE;
            if !width.is_finite() || width <= 0.0 || !packet.angle.is_finite() {
                return None;
            }
            let forward = heading(packet.angle);
            let across = Vec3::new(forward.z, 0.0, -forward.x);
            let spans = (0..=RECTANGLE_SEGMENTS)
                .map(|i| {
                    let near = across * (width * (i as f32 / RECTANGLE_SEGMENTS as f32 - 0.5));
                    [near, near + forward * radius]
                })
                .collect();
            return Some(Self {
                spans,
                near_edge: true,
                close_sides: true,
            });
        }

        let (angle, arc, inner) = match packet.shape {
            TelegraphShape::Cone => {
                if !packet.angle.is_finite() || !packet.arc.is_finite() || packet.arc <= 0.0 {
                    return None;
                }
                (packet.angle.rem_euclid(TAU), packet.arc.min(TAU), 0.0)
            }
            TelegraphShape::Ring => {
                let inner = packet.inner / CM_PER_METRE;
                if !inner.is_finite() {
                    return None;
                }
                (0.0, TAU, inner.clamp(0.0, radius))
            }
            _ => (0.0, TAU, 0.0),
        };
        let close_sides = arc < TAU;
        let segments = ((arc / TAU * ROUND_SEGMENTS as f32).ceil() as usize).max(4);
        let mut spans: Vec<_> = (0..=segments)
            .map(|i| {
                let direction = heading(angle + arc * (i as f32 / segments as f32 - 0.5));
                [direction * inner, direction * radius]
            })
            .collect();
        if !close_sides {
            spans[segments] = spans[0];
        }
        Some(Self {
            spans,
            near_edge: inner > 0.0 && inner < radius,
            close_sides,
        })
    }
}

fn palette(kind: TelegraphKind, color: u8) -> (Color, Color) {
    // Same sRGB palette as effects/telegraphs.js; trial kinds override the color byte.
    let (fill, edge) = match kind {
        TelegraphKind::Avoid => match color {
            1 => (0x9a3cff, 0xd59aff),
            2 => (0x2fd84a, 0x9dff9d),
            _ => (0xff2a14, 0xff7a50),
        },
        TelegraphKind::Stack => (0xffc21a, 0xffe680),
        TelegraphKind::Spread => (0xff3cc8, 0xff9de6),
        TelegraphKind::Tower => (0x2f8bff, 0x9fd0ff),
        TelegraphKind::Tankbuster => (0xff7a00, 0xffc070),
        TelegraphKind::Proximity => (0xb0102a, 0xff5070),
        TelegraphKind::Doom => (0x3a0050, 0xb04cff),
    };
    let srgb = |hex: u32| Color::rgb_u8((hex >> 16) as u8, (hex >> 8) as u8, hex as u8);
    (srgb(fill), srgb(edge))
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::{asset::AssetPlugin, gizmos::GizmoPlugin, render::render_resource::Shader};
    use std::f32::consts::FRAC_PI_2;

    fn packet(id: u16, shape: TelegraphShape) -> Telegraph {
        Telegraph {
            id,
            shape,
            x: 521_200.0,
            y: 522_400.0,
            radius: 800.0,
            inner: 200.0,
            angle: FRAC_PI_2,
            arc: FRAC_PI_2,
            duration_ms: 1000,
            color: 2,
            kind: TelegraphKind::Avoid,
            follow: None,
            linger_ms: 0,
        }
    }

    #[test]
    fn dungeon_telegraph_shapes_use_absolute_cm_and_server_axes() {
        let circle =
            ActiveTelegraph::new(&packet(1, TelegraphShape::Circle), Duration::ZERO).unwrap();
        assert_eq!(circle.center, Vec3::new(5212.0, 0.0, -5224.0));
        assert_eq!(
            circle.footprint.spans.first(),
            circle.footprint.spans.last()
        );
        assert!(!circle.footprint.near_edge && !circle.footprint.close_sides);

        let ring = Footprint::new(&packet(2, TelegraphShape::Ring)).unwrap();
        assert!(ring.near_edge && !ring.close_sides);
        for [near, far] in ring.spans {
            assert!((near.length() - 2.0).abs() < 1e-5);
            assert!((far.length() - 8.0).abs() < 1e-5);
            assert!((near.lerp(far, 0.5).length() - 5.0).abs() < 1e-5);
        }

        let cone = Footprint::new(&packet(3, TelegraphShape::Cone)).unwrap();
        assert!(!cone.near_edge && cone.close_sides);
        assert_eq!(cone.spans[0][0], Vec3::ZERO);
        let start = cone.spans[0][1];
        let end = cone.spans.last().unwrap()[1];
        assert!((start - Vec3::new(1.0, 0.0, -1.0).normalize() * 8.0).length() < 1e-5);
        assert!((end - Vec3::new(-1.0, 0.0, -1.0).normalize() * 8.0).length() < 1e-5);

        let rect = Footprint::new(&packet(4, TelegraphShape::Rectangle)).unwrap();
        assert!(rect.near_edge && rect.close_sides);
        let [near, far] = rect.spans[0];
        assert!((near - Vec3::X).length() < 1e-5);
        assert!((far - Vec3::new(1.0, 0.0, -8.0)).length() < 1e-5);
        assert!((rect.spans.last().unwrap()[0] + Vec3::X).length() < 1e-5);
    }

    fn game() -> App {
        let zone_id = ZoneId::new(301).unwrap();
        let mut app = App::new();
        app.add_plugins((TaskPoolPlugin::default(), AssetPlugin::default()))
            .add_asset::<Shader>()
            .add_plugins(GizmoPlugin)
            .add_state::<AppState>()
            .insert_resource(State::new(AppState::Game))
            .init_resource::<Time>()
            .add_event::<RoseBrowserEvent>()
            .add_event::<LoadZoneEvent>()
            .insert_resource(GameConnection {
                client_message_tx: tokio::sync::mpsc::unbounded_channel().0,
                server_message_rx: crossbeam_channel::unbounded().1,
            })
            .insert_resource(ClientEntityList {
                zone_id: Some(zone_id),
                ..default()
            })
            .insert_resource(CurrentZone {
                id: zone_id,
                handle: default(),
            })
            .insert_resource(ActiveDungeonLayout {
                zone_id,
                dungeon_id: 1,
                layout: default(),
            });
        install(&mut app);
        app
    }

    fn send(app: &mut App, message: DungeonServerMessage) {
        app.world
            .send_event(RoseBrowserEvent(ServerMessage::Dungeon(message)));
    }

    fn active(app: &App) -> &[ActiveTelegraph] {
        &app.world.resource::<DungeonVisuals>().active
    }

    fn tick(app: &mut App, ms: u64) {
        let mut time = app.world.resource_mut::<Time>();
        let instant = time.startup() + Duration::from_millis(ms);
        time.update_with_instant(instant);
        app.update();
    }

    #[test]
    fn dungeon_telegraph_follows_late_spawn_and_freezes_during_linger() {
        let mut app = game();
        let mut marker = packet(1, TelegraphShape::Circle);
        let id = ClientEntityId(2);
        marker.follow = Some(id);
        marker.linger_ms = 600;
        send(&mut app, DungeonServerMessage::Telegraph(marker));
        tick(&mut app, 0);
        assert_eq!(active(&app)[0].center, ground_point_cm(marker.x, marker.y));

        let entity = app
            .world
            .spawn(Position::new(Vec3::new(521_400.0, 522_600.0, 10.0)))
            .id();
        app.world.resource_mut::<ClientEntityList>().add(id, entity);
        tick(&mut app, 500);
        let last = Vec3::new(5214.0, 0.0, -5226.0);
        assert_eq!(active(&app)[0].center, last);
        assert_eq!(
            active(&app)[0].phase(Duration::from_millis(500)),
            (0.5, 1.0)
        );

        app.world.get_mut::<Position>(entity).unwrap().x += 200.0;
        tick(&mut app, 1300);
        assert_eq!(active(&app)[0].center, last);
        assert_eq!(
            active(&app)[0].phase(Duration::from_millis(1300)),
            (1.0, 0.5)
        );
        tick(&mut app, 1600);
        assert!(active(&app).is_empty());
    }

    #[test]
    fn dungeon_telegraphs_replace_ids_and_clear_on_snapshot_leave_and_load() {
        use DungeonServerMessage::{Left, Telegraph as Show, TelegraphClear};

        let mut app = game();
        let circle = packet(1, TelegraphShape::Circle);
        let ring = packet(2, TelegraphShape::Ring);
        send(&mut app, Show(circle));
        send(&mut app, TelegraphClear);
        send(&mut app, Show(ring));
        send(
            &mut app,
            Show(Telegraph {
                id: ring.id,
                ..circle
            }),
        );
        tick(&mut app, 0);
        assert_eq!(active(&app).len(), 1);
        assert_eq!(active(&app)[0].id, ring.id);
        assert!(!active(&app)[0].footprint.near_edge);

        // Same-zone reload drops both existing warnings and packets queued for the old visit.
        let zone_id = app.world.resource::<CurrentZone>().id;
        app.world.send_event(LoadZoneEvent::new(zone_id));
        send(&mut app, Show(ring));
        tick(&mut app, 100);
        assert!(active(&app).is_empty());
        send(&mut app, Show(circle));
        tick(&mut app, 200);
        assert_eq!(active(&app).len(), 1);

        app.world.resource_mut::<ClientEntityList>().zone_id = ZoneId::new(302);
        tick(&mut app, 300);
        assert!(active(&app).is_empty());
        app.world.resource_mut::<ClientEntityList>().zone_id = Some(zone_id);
        send(&mut app, Show(circle));
        tick(&mut app, 400);
        assert_eq!(active(&app).len(), 1);
        send(&mut app, Left);
        send(&mut app, Show(ring));
        tick(&mut app, 500);
        assert!(active(&app).is_empty());
    }

    #[test]
    fn dungeon_telegraph_snapshot_pool_is_full_and_kind_overrides_color() {
        let mut pool = packet(1, TelegraphShape::Circle);
        pool.duration_ms = 0;
        assert!(ActiveTelegraph::new(&pool, Duration::ZERO).is_none());
        pool.linger_ms = 900;
        let warned = ActiveTelegraph::new(&pool, Duration::ZERO).unwrap();
        assert_eq!(warned.phase(Duration::ZERO), (1.0, 1.0));
        assert_eq!(warned.edge, Color::rgb_u8(0x9d, 0xff, 0x9d));
        pool.kind = TelegraphKind::Tower;
        let tower = ActiveTelegraph::new(&pool, Duration::ZERO).unwrap();
        assert_eq!(tower.edge, Color::rgb_u8(0x9f, 0xd0, 0xff));
    }
}
