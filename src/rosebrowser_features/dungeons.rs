//! Native dungeon dialogs for RoseBrowser's 0x72e protocol. The world packets
//! keep their server units (cm). This module does not apply Layout, Telegraph
//! or Status to the scene, movement or combat.

use std::{
    borrow::Cow,
    collections::BTreeMap,
    time::{Duration, Instant},
};

use anyhow::Context;
use bevy::prelude::{EventReader, EventWriter, Local, Query, Res, ResMut, Vec2, With};
use bevy_egui::{egui, EguiContexts};
use rose_data::{
    DungeonCorridor, DungeonKind, DungeonLayout, DungeonRoom, DungeonWallStyle, Item, NpcId,
};
use rose_game_common::{
    components::CharacterInfo,
    messages::{
        client::ClientMessage,
        dungeon::{
            dungeon_roles_of_job, ChestState, DungeonBossState, DungeonClientRequest,
            DungeonListEntry, DungeonMessageKind, DungeonRankingEntry, DungeonReadyMember,
            DungeonRole, DungeonServerMessage, LootRollChoice, LootRollEntry, ReadyState,
            Telegraph, TelegraphKind, TelegraphShape,
        },
        server::ServerMessage,
    },
};
use rose_network_common::{Packet, PacketError, PacketReader};
use rose_network_irose::{
    common_packets::{PacketReadEntityId, PacketReadItems},
    dungeon_packets::PacketClientDungeon,
    game_server_packets::ServerPackets,
};
use tokio::sync::mpsc::WeakUnboundedSender;

use super::RoseBrowserEvent;
use crate::{
    components::{PlayerCharacter, Position},
    events::ChatboxEvent,
    resources::{GameConnection, GameData},
    ui::UiStateWindows,
};

#[cfg(feature = "rmlui")]
use crate::{rmlui::RmlUiPort, ui::UiStateDragAndDrop};

#[cfg(feature = "rmlui")]
mod leaderboard;
#[cfg(feature = "rmlui")]
mod rml;

pub(super) fn encode_client(message: &ClientMessage) -> Option<Packet> {
    match message {
        ClientMessage::Dungeon(request) => {
            Some(Packet::from(&PacketClientDungeon { request: *request }))
        }
        _ => None,
    }
}

pub(super) fn decode_server(packet: &Packet) -> anyhow::Result<Option<ServerMessage>> {
    if packet.command != ServerPackets::Dungeon as u16 {
        return Ok(None);
    }
    let mut reader = PacketReader::from(packet);
    let sub = reader.read_u8().context("missing dungeon sub-command")?;
    let message = decode_reply(sub, &mut reader).with_context(|| format!("dungeon reply {sub}"))?;
    Ok(Some(ServerMessage::Dungeon(message)))
}

pub(super) fn is_message(message: &ServerMessage) -> bool {
    matches!(message, ServerMessage::Dungeon(_))
}

fn counted<'a, T>(
    reader: &mut PacketReader<'a>,
    mut read_entry: impl FnMut(&mut PacketReader<'a>) -> Result<T, PacketError>,
) -> Result<Vec<T>, PacketError> {
    (0..reader.read_u8()?).map(|_| read_entry(reader)).collect()
}

fn read_string(reader: &mut PacketReader<'_>) -> Result<String, PacketError> {
    reader.read_null_terminated_utf8().map(str::to_owned)
}

fn read_npc(reader: &mut PacketReader<'_>) -> Result<NpcId, PacketError> {
    NpcId::new(reader.read_u16()?).ok_or(PacketError::InvalidPacket)
}

fn read_roll(reader: &mut PacketReader<'_>) -> Result<LootRollEntry, PacketError> {
    Ok(LootRollEntry {
        name: read_string(reader)?,
        choice: LootRollChoice::from_u8(reader.read_u8()?).ok_or(PacketError::InvalidPacket)?,
        roll: reader.read_u8()?,
    })
}

// Older servers omit whole extensions. Once their first byte is present,
// the rest is required, so truncation does not silently become old-format data.
fn extension_start(reader: &mut PacketReader<'_>) -> Result<Option<u8>, PacketError> {
    match reader.read_u8() {
        Ok(value) => Ok(Some(value)),
        Err(PacketError::UnexpectedEof) => Ok(None),
        Err(error) => Err(error),
    }
}

fn decode_reply(
    sub: u8,
    reader: &mut PacketReader<'_>,
) -> Result<DungeonServerMessage, PacketError> {
    use DungeonServerMessage::*;

    Ok(match sub {
        0 | 16 => {
            let mut dungeons = counted(reader, |reader| {
                Ok(DungeonListEntry {
                    id: reader.read_u16()?,
                    name: read_string(reader)?,
                    description: read_string(reader)?,
                    min_level: reader.read_u16()?,
                    recommended_level: reader.read_u16()?,
                    min_players: reader.read_u8()?,
                    max_players: reader.read_u8()?,
                    xp: reader.read_u32()?,
                    zuly: reader.read_u32()?,
                    bosses: counted(reader, read_npc)?,
                    kind: DungeonKind::Dungeon.to_u8(),
                })
            })?;
            let current_dungeon_id = reader.read_u16()?;
            if let Some(count) = extension_start(reader)? {
                for index in 0..usize::from(count) {
                    let kind = reader.read_u8()?;
                    if let Some(entry) = dungeons.get_mut(index) {
                        entry.kind = kind;
                    }
                }
            }
            List {
                dungeons,
                current_dungeon_id,
                append: sub == 16,
            }
        }
        1 => Message {
            kind: match reader.read_u8()? {
                0 => DungeonMessageKind::Info,
                1 => DungeonMessageKind::Error,
                2 => DungeonMessageKind::Warning,
                _ => return Err(PacketError::InvalidPacket),
            },
            text: read_string(reader)?,
        },
        2 => {
            let dungeon_id = reader.read_u16()?;
            let seconds_left = reader.read_u8()?;
            let mut members = counted(reader, |reader| {
                Ok(DungeonReadyMember {
                    name: read_string(reader)?,
                    state: match reader.read_u8()? {
                        0 => ReadyState::Pending,
                        1 => ReadyState::Accepted,
                        2 => ReadyState::Declined,
                        _ => return Err(PacketError::InvalidPacket),
                    },
                    role: None,
                    bot: false,
                })
            })?;
            if let Some(count) = extension_start(reader)? {
                for index in 0..usize::from(count) {
                    let role = match reader.read_u8()? {
                        0 => None,
                        role => Some(DungeonRole::from_u8(role).ok_or(PacketError::InvalidPacket)?),
                    };
                    let bot = reader.read_u8()? != 0;
                    if let Some(member) = members.get_mut(index) {
                        member.role = role;
                        member.bot = bot;
                    }
                }
            }
            ReadyCheck {
                dungeon_id,
                seconds_left,
                members,
            }
        }
        3 => ReadyCheckEnd {
            success: reader.read_u8()? != 0,
        },
        4 => State {
            dungeon_id: reader.read_u16()?,
            elapsed_secs: reader.read_u32()?,
            time_limit_secs: reader.read_u32()?,
            deaths: reader.read_u16()?,
            trash_killed: reader.read_u16()?,
            trash_total: reader.read_u16()?,
            bosses: counted(reader, |reader| {
                let npc = read_npc(reader)?;
                let state = match reader.read_u8()? {
                    0 => DungeonBossState::Alive,
                    1 => DungeonBossState::Engaged,
                    2 => DungeonBossState::Dead,
                    _ => return Err(PacketError::InvalidPacket),
                };
                Ok((npc, state))
            })?,
        },
        5 => {
            let entity_id = reader.read_option_entity_id()?;
            let npc_id = reader.read_u16()?;
            let hp = reader.read_u32()?;
            let max_hp = reader.read_u32()?;
            let flags = reader.read_u8()?;
            BossFrame {
                entity_id,
                npc_id,
                hp,
                max_hp,
                enraged: flags & 1 != 0,
                shielded: flags & 2 != 0,
                cast_name: read_string(reader)?,
                cast_total_ms: reader.read_u16()?,
                cast_left_ms: reader.read_u16()?,
            }
        }
        6 => {
            let mut telegraph = self::Telegraph {
                id: reader.read_u16()?,
                shape: match reader.read_u8()? {
                    0 => TelegraphShape::Circle,
                    1 => TelegraphShape::Ring,
                    2 => TelegraphShape::Cone,
                    3 => TelegraphShape::Rectangle,
                    _ => return Err(PacketError::InvalidPacket),
                },
                x: reader.read_f32()?,
                y: reader.read_f32()?,
                radius: reader.read_f32()?,
                inner: reader.read_f32()?,
                angle: reader.read_f32()?,
                arc: reader.read_f32()?,
                duration_ms: reader.read_u16()?,
                color: reader.read_u8()?,
                kind: TelegraphKind::default(),
                follow: None,
                linger_ms: 0,
            };
            if let Some(kind) = extension_start(reader)? {
                telegraph.kind = match kind {
                    0 => TelegraphKind::Avoid,
                    1 => TelegraphKind::Stack,
                    2 => TelegraphKind::Spread,
                    3 => TelegraphKind::Tower,
                    4 => TelegraphKind::Tankbuster,
                    5 => TelegraphKind::Proximity,
                    6 => TelegraphKind::Doom,
                    _ => return Err(PacketError::InvalidPacket),
                };
                telegraph.follow = reader.read_option_entity_id()?;
                telegraph.linger_ms = reader.read_u16()?;
            }
            Telegraph(telegraph)
        }
        7 => TelegraphClear,
        8 => Chest {
            chest_id: reader.read_u16()?,
            x: reader.read_f32()?,
            y: reader.read_f32()?,
            state: match reader.read_u8()? {
                0 => ChestState::Closed,
                1 => ChestState::Opened,
                2 => ChestState::Removed,
                _ => return Err(PacketError::InvalidPacket),
            },
        },
        9 => LootRoll {
            chest_id: reader.read_u16()?,
            seconds: reader.read_u8()?,
            items: counted(reader, |reader| {
                let index = reader.read_u8()?;
                let item = reader.read_item_full()?.ok_or(PacketError::InvalidPacket)?;
                Ok((index, item))
            })?,
        },
        10 => {
            let chest_id = reader.read_u16()?;
            let loot_index = reader.read_u8()?;
            let winner = read_roll(reader)?;
            LootResult {
                chest_id,
                loot_index,
                winner: (!winner.name.is_empty()).then_some(winner),
                rolls: counted(reader, read_roll)?,
            }
        }
        11 => Complete {
            dungeon_id: reader.read_u16()?,
            duration_secs: reader.read_u32()?,
            deaths: reader.read_u16()?,
            xp: reader.read_u32()?,
            zuly: reader.read_u32()?,
            rank: reader.read_u16()?,
        },
        12 => Ranking {
            dungeon_id: reader.read_u16()?,
            entries: counted(reader, |reader| {
                Ok(DungeonRankingEntry {
                    duration_secs: reader.read_u32()?,
                    deaths: reader.read_u16()?,
                    party_size: reader.read_u8()?,
                    members: read_string(reader)?,
                    completed_unix: reader.read_u32()?,
                })
            })?,
        },
        13 => Left,
        14 => {
            let dungeon_id = reader.read_u16()?;
            let corridors = counted(reader, |reader| {
                let half_width = reader.read_f32()?;
                let points = (0..reader.read_u16()?)
                    .map(|_| Ok([reader.read_f32()?, reader.read_f32()?]))
                    .collect::<Result<_, PacketError>>()?;
                Ok(DungeonCorridor { half_width, points })
            })?;
            let rooms = counted(reader, |reader| {
                Ok(DungeonRoom {
                    x: reader.read_f32()?,
                    y: reader.read_f32()?,
                    radius: reader.read_f32()?,
                })
            })?;
            let wall_style = if let Some(first) = extension_start(reader)? {
                let zsc = if first == 0 {
                    String::new()
                } else {
                    let mut path = vec![first];
                    path.extend_from_slice(reader.read_null_terminated_bytes()?);
                    String::from_utf8(path).map_err(|_| PacketError::InvalidPacket)?
                };
                let objects = counted(reader, PacketReader::read_u16)?;
                (!zsc.is_empty() && !objects.is_empty())
                    .then_some(DungeonWallStyle { zsc, objects })
            } else {
                None
            };
            Layout {
                dungeon_id,
                layout: DungeonLayout { corridors, rooms },
                wall_style,
            }
        }
        15 => {
            let dungeon_id = reader.read_u16()?;
            let queued = reader.read_u8()?;
            let needed = reader.read_u8()?;
            let waited_secs = reader.read_u32()?;
            let (roles, tanks, healers, dps) = match extension_start(reader)? {
                Some(roles) => (
                    roles,
                    reader.read_u8()?,
                    reader.read_u8()?,
                    reader.read_u8()?,
                ),
                None => (0, 0, 0, 0),
            };
            QueueStatus {
                dungeon_id,
                queued,
                needed,
                waited_secs,
                roles,
                tanks,
                healers,
                dps,
            }
        }
        17 => Status {
            entity_id: reader.read_entity_id()?,
            status_id: reader.read_u16()?,
            value: reader.read_i32()?,
            duration_ms: reader.read_u32()?,
        },
        _ => return Err(PacketError::InvalidPacket),
    })
}

#[derive(Default)]
pub(super) struct DungeonUi {
    connection: Option<WeakUnboundedSender<ClientMessage>>,
    catalog: Option<Vec<DungeonListEntry>>,
    selected_id: u16,
    current_id: u16,
    role_preference: u8,
    finder_was_open: bool,
    notice: Option<(DungeonMessageKind, String)>,
    ready: Option<ReadyCheck>,
    queue: Option<Queue>,
    instance: InstanceUi,
    completion: Option<Completion>,
    ranking: Option<RankingView>,
    #[cfg(feature = "rmlui")]
    finder_rml: rml::Finder,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct FinderRoles {
    allowed: u8,
    selected: u8,
}

impl FinderRoles {
    fn toggled(self, role: DungeonRole) -> Option<u8> {
        let bit = role.bit();
        let next = self.selected ^ bit;
        (self.allowed & bit != 0 && next != 0).then_some(next)
    }
}

struct ReadyCheck {
    dungeon_id: u16,
    deadline: Instant,
    members: Vec<DungeonReadyMember>,
    answer_sent: bool,
}

struct Queue {
    dungeon_id: u16,
    queued: u8,
    needed: u8,
    waited_secs: u32,
    received_at: Instant,
    roles: u8,
    tanks: u8,
    healers: u8,
    dps: u8,
}

impl Queue {
    fn summary(&self, catalog: &[DungeonListEntry], now: Instant) -> String {
        let waited = u64::from(self.waited_secs)
            .saturating_add(now.saturating_duration_since(self.received_at).as_secs());
        format!(
            "Queue: {} · {}/{} · {}",
            dungeon_name(catalog, self.dungeon_id),
            self.queued,
            self.needed,
            duration_text(waited)
        )
    }

    fn role_summary(&self) -> Option<String> {
        if self.roles == 0 {
            return None;
        }
        let roles = DungeonRole::ALL
            .into_iter()
            .filter(|role| self.roles & role.bit() != 0)
            .map(DungeonRole::name)
            .collect::<Vec<_>>()
            .join(" / ");
        Some(format!(
            "Your roles: {roles} · Available: {} tank, {} healer, {} DPS",
            self.tanks, self.healers, self.dps
        ))
    }
}

#[derive(Default)]
struct InstanceUi {
    tracker: Option<Tracker>,
    completed_secs: Option<u32>,
    boss: Option<BossFrame>,
    chests: BTreeMap<u16, Chest>,
    loot: BTreeMap<u16, LootSession>,
    loot_open: bool,
    confirm_leave: bool,
}

struct Tracker {
    dungeon_id: u16,
    received_at: Instant,
    elapsed_secs: u32,
    time_limit_secs: u32,
    deaths: u16,
    trash_killed: u16,
    trash_total: u16,
    bosses: Vec<(NpcId, DungeonBossState)>,
}

struct BossFrame {
    npc_id: u16,
    hp: u32,
    max_hp: u32,
    enraged: bool,
    shielded: bool,
    cast_name: String,
    cast_total_ms: u16,
    cast_deadline: Instant,
}

struct Chest {
    position: Vec2,
    state: ChestState,
}

struct LootSession {
    deadline: Instant,
    items: Vec<LootRow>,
}

struct LootRow {
    index: u8,
    item: Item,
    choice_sent: Option<LootRollChoice>,
    result: Option<LootResult>,
}

struct LootResult {
    winner: Option<LootRollEntry>,
    rolls: Vec<LootRollEntry>,
}

struct Completion {
    dungeon_id: u16,
    duration_secs: u32,
    deaths: u16,
    xp: u32,
    zuly: u32,
    rank: u16,
}

struct RankingView {
    dungeon_id: u16,
    entries: Option<Vec<DungeonRankingEntry>>,
    #[cfg(feature = "rmlui")]
    presentation: leaderboard::Presentation,
}

impl DungeonUi {
    fn receive(
        &mut self,
        message: &DungeonServerMessage,
        now: Instant,
        finder_open: &mut bool,
        data: &GameData,
        chat: &mut EventWriter<ChatboxEvent>,
    ) {
        use DungeonServerMessage::*;

        match message {
            List {
                dungeons,
                current_dungeon_id,
                append,
            } => {
                let catalog = self.catalog.get_or_insert_with(Vec::new);
                if !append {
                    catalog.clear();
                }
                catalog.extend(dungeons.iter().cloned());
                catalog.sort_by_key(|entry| (entry.kind, entry.min_level, entry.id));
                self.current_id = *current_dungeon_id;
            }
            Message { kind, text } => {
                chat.send(ChatboxEvent::System(format!("[Dungeon] {text}")));
                if *kind != DungeonMessageKind::Warning {
                    self.notice = Some((*kind, text.clone()));
                }
            }
            ReadyCheck {
                dungeon_id,
                seconds_left,
                members,
            } => {
                let answer_sent = self
                    .ready
                    .as_ref()
                    .is_some_and(|check| check.dungeon_id == *dungeon_id && check.answer_sent);
                self.ready = Some(self::ReadyCheck {
                    dungeon_id: *dungeon_id,
                    deadline: now + Duration::from_secs(u64::from(*seconds_left)),
                    members: members.clone(),
                    answer_sent,
                });
            }
            ReadyCheckEnd { success } => {
                self.ready = None;
                self.notice = None;
                let text = if *success {
                    *finder_open = false;
                    "Everyone is ready. Entering the dungeon."
                } else {
                    "The ready check failed."
                };
                chat.send(ChatboxEvent::System(format!("[Dungeon] {text}")));
            }
            State {
                dungeon_id,
                elapsed_secs,
                time_limit_secs,
                deaths,
                trash_killed,
                trash_total,
                bosses,
            } => {
                if self
                    .instance
                    .tracker
                    .as_ref()
                    .is_some_and(|tracker| tracker.dungeon_id != *dungeon_id)
                {
                    self.instance = InstanceUi::default();
                }
                self.current_id = *dungeon_id;
                self.instance.tracker = Some(Tracker {
                    dungeon_id: *dungeon_id,
                    received_at: now,
                    elapsed_secs: *elapsed_secs,
                    time_limit_secs: *time_limit_secs,
                    deaths: *deaths,
                    trash_killed: *trash_killed,
                    trash_total: *trash_total,
                    bosses: bosses.clone(),
                });
            }
            BossFrame {
                entity_id,
                npc_id,
                hp,
                max_hp,
                enraged,
                shielded,
                cast_name,
                cast_total_ms,
                cast_left_ms,
            } => {
                self.instance.boss = entity_id.map(|_| self::BossFrame {
                    npc_id: *npc_id,
                    hp: *hp,
                    max_hp: *max_hp,
                    enraged: *enraged,
                    shielded: *shielded,
                    cast_name: cast_name.clone(),
                    cast_total_ms: *cast_total_ms,
                    cast_deadline: now + Duration::from_millis(u64::from(*cast_left_ms)),
                });
            }
            Chest {
                chest_id,
                x,
                y,
                state,
            } => {
                if *state == ChestState::Removed {
                    self.instance.chests.remove(chest_id);
                } else {
                    self.instance.chests.insert(
                        *chest_id,
                        self::Chest {
                            position: Vec2::new(*x, *y),
                            state: *state,
                        },
                    );
                }
            }
            LootRoll {
                chest_id,
                seconds,
                items,
            } => {
                self.instance.loot.insert(
                    *chest_id,
                    LootSession {
                        deadline: now + Duration::from_secs(u64::from(*seconds)),
                        items: items
                            .iter()
                            .map(|(index, item)| LootRow {
                                index: *index,
                                item: item.clone(),
                                choice_sent: None,
                                result: None,
                            })
                            .collect(),
                    },
                );
                self.instance.loot_open = true;
            }
            LootResult {
                chest_id,
                loot_index,
                winner,
                rolls,
            } => {
                let row = self.instance.loot.get_mut(chest_id).and_then(|session| {
                    session
                        .items
                        .iter_mut()
                        .find(|row| row.index == *loot_index)
                });
                let label = row.as_ref().map_or_else(
                    || format!("Chest #{chest_id}, item #{}", u16::from(*loot_index) + 1),
                    |row| item_name(data, &row.item),
                );
                chat.send(ChatboxEvent::System(format!(
                    "[Loot] {label}: {}",
                    winner_text(winner.as_ref())
                )));
                if let Some(row) = row {
                    row.result = Some(self::LootResult {
                        winner: winner.clone(),
                        rolls: rolls.clone(),
                    });
                }
            }
            Complete {
                dungeon_id,
                duration_secs,
                deaths,
                xp,
                zuly,
                rank,
            } => {
                if self.current_id == *dungeon_id {
                    self.instance.completed_secs = Some(*duration_secs);
                }
                self.completion = Some(Completion {
                    dungeon_id: *dungeon_id,
                    duration_secs: *duration_secs,
                    deaths: *deaths,
                    xp: *xp,
                    zuly: *zuly,
                    rank: *rank,
                });
            }
            Ranking {
                dungeon_id,
                entries,
            } => {
                if let Some(view) = self
                    .ranking
                    .as_mut()
                    .filter(|view| view.dungeon_id == *dungeon_id)
                {
                    view.entries = Some(entries.clone());
                }
            }
            Left => {
                self.current_id = 0;
                self.instance = InstanceUi::default();
                self.ready = None;
            }
            QueueStatus {
                dungeon_id,
                queued,
                needed,
                waited_secs,
                roles,
                tanks,
                healers,
                dps,
            } => {
                self.queue = (*dungeon_id != 0).then_some(Queue {
                    dungeon_id: *dungeon_id,
                    queued: *queued,
                    needed: *needed,
                    waited_secs: *waited_secs,
                    received_at: now,
                    roles: *roles,
                    tanks: *tanks,
                    healers: *healers,
                    dps: *dps,
                });
            }
            Layout { .. } | Telegraph(_) | TelegraphClear | Status { .. } => {}
        }
    }

    fn roles(&self, allowed: u8) -> u8 {
        let preferred = self.role_preference & allowed;
        if preferred != 0 {
            preferred
        } else {
            // Same initial preference as the web finder, within the shared job mask.
            DungeonRole::ALL
                .into_iter()
                .map(DungeonRole::bit)
                .find(|bit| allowed & bit != 0)
                .unwrap_or_default()
        }
    }

    fn finder_roles(&self, allowed: u8) -> FinderRoles {
        FinderRoles {
            allowed,
            selected: self.roles(allowed),
        }
    }

    fn set_finder_roles(&mut self, connection: &GameConnection, roles: u8) {
        if send(connection, DungeonClientRequest::SetRoles { roles }) {
            self.role_preference = roles;
        }
    }

    fn request_start(
        &mut self,
        connection: &GameConnection,
        dungeon_id: u16,
        queue_roles: Option<u8>,
    ) {
        let request = match queue_roles {
            Some(roles) => DungeonClientRequest::QueueJoin { dungeon_id, roles },
            None => DungeonClientRequest::Enter { dungeon_id },
        };
        if send(connection, request) {
            self.notice = None;
        }
    }

    fn in_progress_id(&self) -> Option<u16> {
        self.instance
            .tracker
            .as_ref()
            .map(|tracker| tracker.dungeon_id)
            .or_else(|| (self.current_id != 0).then_some(self.current_id))
    }

    fn request_ranking(&mut self, connection: &GameConnection, dungeon_id: u16) -> bool {
        if !send_ranking_request(connection, dungeon_id) {
            return false;
        }
        self.ranking = Some(RankingView {
            dungeon_id,
            entries: None,
            #[cfg(feature = "rmlui")]
            presentation: leaderboard::Presentation::default(),
        });
        true
    }

    fn finder(
        &mut self,
        ui: &mut egui::Ui,
        connection: &GameConnection,
        data: &GameData,
        player: Option<&CharacterInfo>,
        now: Instant,
    ) {
        use DungeonClientRequest::*;

        let catalog = self.catalog.as_deref().unwrap_or_default();
        let selected = selected_entry(catalog.iter(), self.selected_id, self.current_id);
        let selected_id = if let Some(entry) = selected {
            let mut id = entry.id;
            egui::ComboBox::from_id_source("dungeon_catalog")
                .selected_text(catalog_label(entry))
                .show_ui(ui, |ui| {
                    for entry in catalog {
                        if ui
                            .selectable_value(&mut id, entry.id, catalog_label(entry))
                            .clicked()
                        {
                            self.selected_id = entry.id;
                        }
                    }
                });
            if let Some(entry) = catalog.iter().find(|entry| entry.id == id) {
                ui.label(&entry.description);
                ui.label(format!(
                    "Level {}+ (recommended: {}) · {}–{} players",
                    entry.min_level, entry.recommended_level, entry.min_players, entry.max_players
                ));
                if entry.xp != 0 || entry.zuly != 0 {
                    ui.label(format!("Rewards: {} XP · {} Zuly", entry.xp, entry.zuly));
                }
                if let Some(bosses) = boss_names(data, entry) {
                    ui.label(format!("Bosses: {bosses}"));
                }
            }
            Some(id)
        } else {
            ui.label(if self.catalog.is_some() {
                "No dungeons listed by the server."
            } else {
                "Waiting for the dungeon list…"
            });
            None
        };
        let ranking_id = ui
            .horizontal(|ui| {
                if ui.button("Refresh list").clicked() {
                    send(connection, ListRequest);
                }
                selected_id.filter(|_| ui.button("Leaderboard").clicked())
            })
            .inner;
        ui.separator();

        if let Some(id) = self.in_progress_id() {
            ui.label(format!("In progress: {}", dungeon_name(catalog, id)));
            if ui.button("Leave dungeon…").clicked() {
                self.instance.confirm_leave = true;
            }
        } else if let Some(queue) = &self.queue {
            ui.label(queue.summary(catalog, now));
            if let Some(summary) = queue.role_summary() {
                ui.label(summary);
            }
            ui.horizontal(|ui| {
                if ui.button("Start with bots").clicked() {
                    send(connection, QueueStartWithBots);
                }
                if ui.button("Leave queue").clicked() {
                    send(connection, QueueLeave);
                }
            });
        } else if self.ready.is_some() {
            ui.label("Ready check in progress.");
        } else if let Some(dungeon_id) = selected_id {
            let allowed = player.map(|player| dungeon_roles_of_job(player.job));
            if let Some(allowed) = allowed {
                ui.horizontal(|ui| {
                    ui.label("Queue as:");
                    for role in DungeonRole::ALL {
                        let roles = self.finder_roles(allowed);
                        let next = roles.toggled(role);
                        let clicked = ui
                            .add_enabled(
                                next.is_some(),
                                egui::SelectableLabel::new(
                                    roles.selected & role.bit() != 0,
                                    role.name(),
                                ),
                            )
                            .clicked();
                        if let Some(next) = next.filter(|_| clicked) {
                            self.set_finder_roles(connection, next);
                        }
                    }
                });
            }
            ui.horizontal(|ui| {
                if ui.button("Enter with my group").clicked() {
                    self.request_start(connection, dungeon_id, None);
                }
                if ui.button("Find a random group").clicked() {
                    let roles = allowed.map_or(0, |allowed| self.roles(allowed));
                    self.request_start(connection, dungeon_id, Some(roles));
                }
            });
        }

        if let Some((kind, text)) = &self.notice {
            if *kind == DungeonMessageKind::Error {
                ui.colored_label(ui.visuals().error_fg_color, text);
            } else {
                ui.label(text);
            }
        }
        if let Some(dungeon_id) = ranking_id {
            self.request_ranking(connection, dungeon_id);
        }
    }
}

pub(super) fn ui_system(
    mut egui_contexts: EguiContexts,
    mut events: EventReader<RoseBrowserEvent>,
    mut windows: ResMut<UiStateWindows>,
    game_connection: Option<Res<GameConnection>>,
    data: Res<GameData>,
    player: Query<(&CharacterInfo, &Position), With<PlayerCharacter>>,
    mut chat: EventWriter<ChatboxEvent>,
    mut state: Local<DungeonUi>,
    #[cfg(feature = "rmlui")] mut rml_port: Option<ResMut<RmlUiPort>>,
    #[cfg(feature = "rmlui")] dnd: Option<Res<UiStateDragAndDrop>>,
) {
    let Some(connection) = game_connection
        .as_deref()
        .filter(|c| !c.client_message_tx.is_closed())
    else {
        events.clear();
        *state = DungeonUi::default();
        windows.dungeon_open = false;
        #[cfg(feature = "rmlui")]
        if let Some(port) = rml_port.as_deref_mut() {
            port.dungeon_finder.visible = false;
            port.dungeon_finder.take_clicks();
            port.dungeon_leaderboard.visible = false;
            port.dungeon_leaderboard.raise_requested = false;
            port.dungeon_leaderboard.take_clicks();
        }
        return;
    };
    if !state
        .connection
        .as_ref()
        .and_then(WeakUnboundedSender::upgrade)
        .is_some_and(|tx| tx.same_channel(&connection.client_message_tx))
    {
        *state = DungeonUi {
            connection: Some(connection.client_message_tx.downgrade()),
            ..Default::default()
        };
    }

    let now = Instant::now();
    for event in events.iter() {
        if let ServerMessage::Dungeon(message) = &event.0 {
            state.receive(message, now, &mut windows.dungeon_open, &data, &mut chat);
        }
    }

    let ctx = egui_contexts.ctx_mut();
    let player = player.get_single().ok();
    let character = player.map(|(player, _)| player);
    if windows.dungeon_open && !state.finder_was_open {
        send(connection, DungeonClientRequest::ListRequest);
        if let Some(player) = character {
            let roles = state.roles(dungeon_roles_of_job(player.job));
            send(connection, DungeonClientRequest::SetRoles { roles });
        }
    }

    #[cfg(feature = "rmlui")]
    let using_rml = match rml_port.as_deref_mut() {
        Some(port) => state.draw_rml_finder(
            ctx,
            port,
            dnd.as_deref(),
            &mut windows,
            connection,
            &data,
            character,
            now,
        ),
        None => {
            state.finder_rml = rml::Finder::default();
            false
        }
    };
    #[cfg(not(feature = "rmlui"))]
    let using_rml = false;
    if windows.dungeon_open && !using_rml {
        egui::Window::new("Dungeon Finder")
            .default_width(430.0)
            .vscroll(true)
            .open(&mut windows.dungeon_open)
            .show(ctx, |ui| {
                state.finder(ui, connection, &data, character, now);
            });
    }
    state.finder_was_open = windows.dungeon_open;

    let state = &mut *state;
    let catalog = state.catalog.as_deref().unwrap_or_default();
    if let Some(check) = &mut state.ready {
        show_ready(
            ctx,
            connection,
            catalog,
            check,
            player.map(|(player, _)| player.name.as_str()),
            now,
        );
    }
    if state.current_id != 0 || state.instance.tracker.is_some() || state.instance.boss.is_some() {
        egui::Window::new("Dungeon Tracker")
            .default_width(250.0)
            .show(ctx, |ui| {
                let position = player.map(|(_, pos)| Vec2::new(pos.position.x, pos.position.y));
                show_tracker(
                    ui,
                    connection,
                    &data,
                    catalog,
                    &mut state.instance,
                    state.current_id,
                    position,
                    now,
                );
            });
    }
    if state.instance.confirm_leave {
        let mut open = true;
        let mut dismissed = false;
        egui::Window::new("Leave dungeon?")
            .collapsible(false)
            .resizable(false)
            .open(&mut open)
            .show(ctx, |ui| {
                ui.label("Leave the current instance?");
                ui.horizontal(|ui| {
                    if ui.button("Leave dungeon").clicked() {
                        dismissed = send(connection, DungeonClientRequest::Leave);
                    }
                    if ui.button("Cancel").clicked() {
                        dismissed = true;
                    }
                });
            });
        state.instance.confirm_leave = open && !dismissed;
    }
    if state.instance.loot_open {
        egui::Window::new("Dungeon Loot")
            .collapsible(false)
            .default_width(350.0)
            .vscroll(true)
            .open(&mut state.instance.loot_open)
            .show(ctx, |ui| {
                show_loot(ui, connection, &data, &mut state.instance.loot, now);
            });
    }
    if let Some(completion) = &state.completion {
        let mut open = true;
        let mut dismiss = false;
        let mut ranking_id = None;
        egui::Window::new("Dungeon Complete")
            .collapsible(false)
            .open(&mut open)
            .show(ctx, |ui| {
                ui.heading(dungeon_name(catalog, completion.dungeon_id));
                ui.label(format!(
                    "Time: {} · Deaths: {}",
                    duration_text(completion.duration_secs.into()),
                    completion.deaths
                ));
                if completion.xp != 0 || completion.zuly != 0 {
                    ui.label(format!(
                        "Rewards: {} XP · {} Zuly",
                        completion.xp, completion.zuly
                    ));
                }
                if completion.rank != 0 {
                    ui.label(format!("Leaderboard rank #{}", completion.rank));
                }
                ui.horizontal(|ui| {
                    if ui.button("Leaderboard").clicked() {
                        ranking_id = Some(completion.dungeon_id);
                    }
                    dismiss = ui.button("OK").clicked();
                });
            });
        if !open || dismiss || ranking_id.is_some_and(|id| state.request_ranking(connection, id)) {
            state.completion = None;
        }
    }
    #[cfg(feature = "rmlui")]
    let using_rml_ranking = state.draw_rml_leaderboard(
        ctx,
        rml_port.as_deref_mut(),
        dnd.as_deref(),
        &windows,
        connection,
    );
    #[cfg(not(feature = "rmlui"))]
    let using_rml_ranking = false;
    if let Some(view) = state.ranking.as_ref().filter(|_| !using_rml_ranking) {
        let mut open = true;
        egui::Window::new("Dungeon Leaderboard")
            .default_width(440.0)
            .vscroll(true)
            .open(&mut open)
            .show(ctx, |ui| {
                let catalog = state.catalog.as_deref().unwrap_or_default();
                show_ranking(ui, connection, catalog, view);
            });
        if !open {
            state.ranking = None;
        }
    }
}

fn show_ready(
    ctx: &egui::Context,
    connection: &GameConnection,
    catalog: &[DungeonListEntry],
    check: &mut ReadyCheck,
    player_name: Option<&str>,
    now: Instant,
) {
    egui::Window::new("Dungeon Ready Check")
        .collapsible(false)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| {
            let left = check.deadline.saturating_duration_since(now).as_secs_f32();
            ui.heading(dungeon_name(catalog, check.dungeon_id));
            ui.label(format!("{} s left", left.ceil()));
            let mut pending = false;
            for member in &check.members {
                let status = match member.state {
                    ReadyState::Pending => "Waiting",
                    ReadyState::Accepted => "Ready",
                    ReadyState::Declined => "Declined",
                };
                if !member.bot && player_name == Some(member.name.as_str()) {
                    pending = member.state == ReadyState::Pending;
                }
                let bot = if member.bot { " (bot)" } else { "" };
                let role = member.role.map_or("", DungeonRole::name);
                ui.label(format!("{}{bot} {role} — {status}", member.name));
            }
            ui.horizontal(|ui| {
                let enabled = pending && !check.answer_sent && left > 0.0;
                for (accept, label) in [(true, "Accept"), (false, "Decline")] {
                    if ui.add_enabled(enabled, egui::Button::new(label)).clicked() {
                        check.answer_sent =
                            send(connection, DungeonClientRequest::ReadyAnswer { accept });
                    }
                }
            });
        });
}

fn show_tracker(
    ui: &mut egui::Ui,
    connection: &GameConnection,
    data: &GameData,
    catalog: &[DungeonListEntry],
    instance: &mut InstanceUi,
    current_id: u16,
    player_position: Option<Vec2>,
    now: Instant,
) {
    let dungeon_id = instance
        .tracker
        .as_ref()
        .map_or(current_id, |tracker| tracker.dungeon_id);
    if dungeon_id != 0 {
        ui.heading(dungeon_name(catalog, dungeon_id));
    }
    if let Some(tracker) = &instance.tracker {
        let elapsed = instance.completed_secs.map_or_else(
            || {
                u64::from(tracker.elapsed_secs)
                    .saturating_add(now.saturating_duration_since(tracker.received_at).as_secs())
            },
            u64::from,
        );
        let mut time = duration_text(elapsed);
        if tracker.time_limit_secs != 0 {
            time.push_str(&format!(
                " / {}",
                duration_text(tracker.time_limit_secs.into())
            ));
        }
        ui.label(format!("Time: {time} · Deaths: {}", tracker.deaths));
        if tracker.trash_total > 0 {
            ui.label(format!(
                "Monsters: {} / {}",
                tracker.trash_killed, tracker.trash_total
            ));
        }
        for (npc, state) in &tracker.bosses {
            let status = match state {
                DungeonBossState::Alive => "Alive",
                DungeonBossState::Engaged => "Engaged",
                DungeonBossState::Dead => "Defeated",
            };
            ui.label(format!("{} — {status}", npc_name(data, npc.get())));
        }
    }
    if let Some(boss) = &instance.boss {
        ui.separator();
        ui.strong(npc_name(data, boss.npc_id));
        let hp_fraction = boss.hp.min(boss.max_hp) as f32 / boss.max_hp.max(1) as f32;
        ui.add(
            egui::ProgressBar::new(hp_fraction).text(format!("{} / {} HP", boss.hp, boss.max_hp)),
        );
        ui.horizontal(|ui| {
            if boss.enraged {
                ui.strong("Enraged");
            }
            if boss.shielded {
                ui.strong("Shielded");
            }
        });
        let left = boss
            .cast_deadline
            .saturating_duration_since(now)
            .as_secs_f32();
        if !boss.cast_name.is_empty() && boss.cast_total_ms != 0 && left > 0.0 {
            let progress = (1.0 - left * 1000.0 / f32::from(boss.cast_total_ms)).clamp(0.0, 1.0);
            ui.add(
                egui::ProgressBar::new(progress).text(format!("{} · {left:.1} s", boss.cast_name)),
            );
        }
    }
    for (&chest_id, chest) in &instance.chests {
        ui.horizontal(|ui| {
            let label = match player_position {
                Some(position) => format!(
                    "Chest #{chest_id} · {:.1} m",
                    position.distance(chest.position) / 100.0
                ),
                None => format!("Chest #{chest_id}"),
            };
            ui.label(label).on_hover_text(format!(
                "Map XY: {:.1}, {:.1} m",
                chest.position.x / 100.0,
                chest.position.y / 100.0
            ));
            if chest.state == ChestState::Closed {
                // The distance is a hint only; the server decides whether this can open.
                if ui.button("Open chest").clicked() {
                    send(connection, DungeonClientRequest::OpenChest { chest_id });
                }
            } else {
                ui.label("Opened");
            }
        });
    }
    ui.horizontal(|ui| {
        if !instance.loot.is_empty() && ui.button("Loot").clicked() {
            instance.loot_open = true;
        }
        if dungeon_id != 0 && ui.button("Leave dungeon…").clicked() {
            instance.confirm_leave = true;
        }
    });
}

fn show_loot(
    ui: &mut egui::Ui,
    connection: &GameConnection,
    data: &GameData,
    sessions: &mut BTreeMap<u16, LootSession>,
    now: Instant,
) {
    ui.small("The server awards winning rolls automatically.");
    for (&chest_id, session) in sessions.iter_mut() {
        let left = session
            .deadline
            .saturating_duration_since(now)
            .as_secs_f32();
        ui.separator();
        ui.strong(format!("Chest #{chest_id}"));
        if session.items.iter().any(|row| row.result.is_none()) {
            if left > 0.0 {
                ui.label(format!("{} s left to roll", left.ceil()));
            } else {
                ui.label("Waiting for the server’s results…");
            }
        }
        for row in &mut session.items {
            ui.label(item_name(data, &row.item));
            if let Some(result) = &row.result {
                let detail = result
                    .rolls
                    .iter()
                    .map(roll_text)
                    .collect::<Vec<_>>()
                    .join("\n");
                ui.label(winner_text(result.winner.as_ref()))
                    .on_hover_text(detail);
            } else if let Some(choice) = row.choice_sent {
                ui.small(format!(
                    "{} sent. Waiting for the result…",
                    choice_name(choice)
                ));
            } else {
                ui.horizontal(|ui| {
                    for choice in [
                        LootRollChoice::Need,
                        LootRollChoice::Greed,
                        LootRollChoice::Pass,
                    ] {
                        if ui
                            .add_enabled(left > 0.0, egui::Button::new(choice_name(choice)))
                            .clicked()
                            && send(
                                connection,
                                DungeonClientRequest::Roll {
                                    chest_id,
                                    loot_index: row.index,
                                    choice,
                                },
                            )
                        {
                            row.choice_sent = Some(choice);
                        }
                    }
                });
            }
        }
    }
}

fn show_ranking(
    ui: &mut egui::Ui,
    connection: &GameConnection,
    catalog: &[DungeonListEntry],
    view: &RankingView,
) {
    ui.heading(dungeon_name(catalog, view.dungeon_id));
    if ui.button("Refresh leaderboard").clicked() {
        send_ranking_request(connection, view.dungeon_id);
    }
    match view.entries.as_deref() {
        None => {
            ui.label("Waiting for the leaderboard…");
        }
        Some([]) => {
            ui.label("No runs recorded.");
        }
        Some(entries) => {
            egui::Grid::new("dungeon_leaderboard_rows")
                .striped(true)
                .show(ui, |ui| {
                    for label in ["Rank", "Time", "Deaths", "Size", "Group", "Date (UTC)"] {
                        ui.strong(label);
                    }
                    ui.end_row();
                    for (index, entry) in entries.iter().enumerate() {
                        ui.label((index + 1).to_string());
                        ui.label(duration_text(entry.duration_secs.into()));
                        ui.label(entry.deaths.to_string());
                        ui.label(entry.party_size.to_string());
                        ui.label(&entry.members);
                        ui.label(ranking_date(entry.completed_unix).unwrap_or_default());
                        ui.end_row();
                    }
                });
        }
    }
}

fn ranking_date(completed_unix: u32) -> Option<String> {
    if completed_unix == 0 {
        return None;
    }
    chrono::DateTime::from_timestamp(completed_unix.into(), 0)
        .map(|date| date.format("%Y-%m-%d").to_string())
}

fn send_ranking_request(connection: &GameConnection, dungeon_id: u16) -> bool {
    send(
        connection,
        DungeonClientRequest::RankingRequest { dungeon_id },
    )
}

fn send(connection: &GameConnection, request: DungeonClientRequest) -> bool {
    connection
        .client_message_tx
        .send(ClientMessage::Dungeon(request))
        .is_ok()
}

fn selected_entry<'a>(
    mut entries: impl Iterator<Item = &'a DungeonListEntry> + Clone,
    preferred: u16,
    current: u16,
) -> Option<&'a DungeonListEntry> {
    entries
        .clone()
        .find(|entry| entry.id == preferred)
        .or_else(|| entries.clone().find(|entry| entry.id == current))
        .or_else(|| entries.next())
}

fn catalog_label(entry: &DungeonListEntry) -> String {
    let kind = match entry.kind {
        kind if kind == DungeonKind::Dungeon.to_u8() => "Dungeon",
        kind if kind == DungeonKind::Trial.to_u8() => "Trial",
        _ => "Activity",
    };
    format!("{kind} · {}", entry.name)
}

fn dungeon_name(catalog: &[DungeonListEntry], id: u16) -> Cow<'_, str> {
    catalog.iter().find(|entry| entry.id == id).map_or_else(
        || Cow::Owned(format!("Dungeon #{id}")),
        |entry| Cow::Borrowed(entry.name.as_str()),
    )
}

fn boss_names(data: &GameData, entry: &DungeonListEntry) -> Option<String> {
    (!entry.bosses.is_empty()).then(|| {
        entry
            .bosses
            .iter()
            .map(|npc| npc_name(data, npc.get()))
            .collect::<Vec<_>>()
            .join(", ")
    })
}

fn npc_name(data: &GameData, id: u16) -> Cow<'_, str> {
    NpcId::new(id)
        .and_then(|id| data.npcs.get_npc(id))
        .filter(|npc| !npc.name.is_empty())
        .map_or_else(
            || Cow::Owned(format!("NPC #{id}")),
            |npc| Cow::Borrowed(npc.name.as_str()),
        )
}

fn item_name(data: &GameData, item: &Item) -> String {
    let reference = item.get_item_reference();
    let name = data
        .items
        .get_base_item(reference)
        .filter(|item| !item.name.is_empty())
        .map_or_else(
            || format!("{:?} #{}", reference.item_type, reference.item_number),
            |item| item.name.clone(),
        );
    let quantity = item.get_quantity();
    if quantity > 1 {
        format!("{name} ×{quantity}")
    } else {
        name
    }
}

fn duration_text(seconds: u64) -> String {
    let hours = seconds / 3600;
    let minutes = (seconds / 60) % 60;
    let seconds = seconds % 60;
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes:02}:{seconds:02}")
    }
}

fn choice_name(choice: LootRollChoice) -> &'static str {
    match choice {
        LootRollChoice::Need => "Need",
        LootRollChoice::Greed => "Greed",
        LootRollChoice::Pass => "Pass",
    }
}

fn roll_text(entry: &LootRollEntry) -> String {
    if entry.choice == LootRollChoice::Pass {
        format!("{} (Pass)", entry.name)
    } else {
        format!(
            "{} ({} {})",
            entry.name,
            choice_name(entry.choice),
            entry.roll
        )
    }
}

fn winner_text(winner: Option<&LootRollEntry>) -> String {
    winner.map_or_else(
        || "No winner".to_owned(),
        |winner| format!("Won by {}", roll_text(winner)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use rose_data::{ItemReference, ItemType, StackableItem};
    use rose_network_common::PacketWriter;
    use rose_network_irose::dungeon_packets::PacketServerDungeon;

    fn wire(hex: &str) -> Packet {
        let digits: String = hex.split_whitespace().collect();
        let mut writer = PacketWriter::new(0x72e);
        for i in (0..digits.len()).step_by(2) {
            writer.write_u8(u8::from_str_radix(&digits[i..i + 2], 16).unwrap());
        }
        writer.into()
    }

    fn decoded(packet: &Packet) -> DungeonServerMessage {
        let message = decode_server(packet).unwrap().unwrap();
        assert!(is_message(&message));
        let ServerMessage::Dungeon(message) = message else {
            panic!("expected a dungeon reply")
        };
        message
    }

    #[test]
    fn client_requests_use_shared_codec_and_only_route_dungeons() {
        use DungeonClientRequest::*;
        for (request, payload) in [
            (ListRequest, "00"),
            (Enter { dungeon_id: 0x1234 }, "01 3412"),
            (ReadyAnswer { accept: true }, "02 01"),
            (ReadyAnswer { accept: false }, "02 00"),
            (Leave, "03"),
            (
                Roll {
                    chest_id: 4,
                    loot_index: 2,
                    choice: LootRollChoice::Need,
                },
                "04 0400 02 02",
            ),
            (RankingRequest { dungeon_id: 3 }, "05 0300"),
            (OpenChest { chest_id: 4 }, "06 0400"),
            (
                QueueJoin {
                    dungeon_id: 3,
                    roles: 6,
                },
                "07 0300 06",
            ),
            (QueueLeave, "08"),
            (SetRoles { roles: 1 }, "09 01"),
            (QueueStartWithBots, "0a"),
        ] {
            let packet = encode_client(&ClientMessage::Dungeon(request)).unwrap();
            assert_eq!(packet.command, 0x72e);
            assert_eq!(packet.data, wire(payload).data);
            assert_eq!(
                PacketClientDungeon::try_from(&packet).unwrap().request,
                request
            );
        }
        assert!(encode_client(&ClientMessage::GetCharacterList).is_none());
        let foreign = PacketWriter::new(0x72d).into();
        assert!(decode_server(&foreign).unwrap().is_none());
    }

    #[test]
    fn server_replies_round_trip_shared_wire_vectors() {
        // Same protocol vectors as rose-network-irose and the web decoder.
        for payload in [
            "00010100416200430008000a000105b80b0000204e00000107100100 0101",
            "10010100416200430008000a000105b80b0000204e00000107100100 0100",
            "0102486900",
            "0201001e02 410001 420001 02 0100 0301",
            "0300",
            "04010041000000100e0000020003002000020710020b1001",
            "0507000710e8030000d0070000035800b80bdc05",
            "05 0000 0000 00000000 00000000 00 00 0000 0000",
            "060900020000803f000000400000c842000000000000003f0000803fd00701 01 0700 0000",
            "07",
            "0803000000803f0000004001",
            "0a03000141000257014200010c",
            "0b0100580200000100b80b0000204e00000200",
            "0c01000158020000000002412c20420001000000",
            "0d",
            "0e010001 0000c842 0200 0000803f000000400000404000008040 01 0000803f000000400000c842 4100 02 11002c01",
            "0f020003054600000005010003",
            "0f 0000 00 00 00000000 00000000",
            "11 0500 0f00 88ffffff 88130000",
        ] {
            let packet = wire(payload);
            let message = decoded(&packet);
            assert_eq!(Packet::from(&PacketServerDungeon { message: &message }).data, packet.data, "{payload}");
        }
    }

    #[test]
    fn legacy_replies_without_extensions_use_protocol_defaults() {
        use DungeonServerMessage::*;
        let List {
            dungeons,
            append: false,
            ..
        } = decoded(&wire(
            "00010100416200430008000a000105b80b0000204e00000107100100",
        ))
        else {
            panic!("expected a list")
        };
        assert_eq!(dungeons[0].kind, DungeonKind::Dungeon.to_u8());
        let ReadyCheck { members, .. } = decoded(&wire("0201001e01410000")) else {
            panic!("expected a ready check")
        };
        assert_eq!(members[0].state, ReadyState::Pending);
        assert_eq!(members[0].role, None);
        assert!(!members[0].bot);
        assert!(matches!(
            decoded(&wire("0f0200030546000000")),
            QueueStatus {
                roles: 0,
                tanks: 0,
                healers: 0,
                dps: 0,
                ..
            }
        ));
        let Telegraph(telegraph) = decoded(&wire(
            "060900020000803f000000400000c842000000000000003f0000803fd00701",
        )) else {
            panic!("expected a telegraph")
        };
        assert_eq!(telegraph.kind, TelegraphKind::Avoid);
        assert_eq!(telegraph.follow, None);
        assert_eq!(telegraph.linger_ms, 0);
        assert_eq!(telegraph.radius, 100.0);
        assert!(matches!(
            decoded(&wire("0e01000000")),
            Layout {
                wall_style: None,
                ..
            }
        ));
    }

    #[test]
    fn loot_preserves_full_item_ids_indices_and_absent_winner() {
        let reference = ItemReference::new(ItemType::Material, 6000);
        let message = DungeonServerMessage::LootRoll {
            chest_id: 3,
            seconds: 7,
            items: vec![(
                4,
                Item::Stackable(StackableItem::new(reference, 42).unwrap()),
            )],
        };
        let packet = Packet::from(&PacketServerDungeon { message: &message });
        let DungeonServerMessage::LootRoll {
            chest_id: 3,
            seconds: 7,
            items,
        } = decoded(&packet)
        else {
            panic!("expected a loot roll")
        };
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].0, 4);
        assert_eq!(items[0].1.get_item_reference(), reference);
        assert_eq!(items[0].1.get_quantity(), 42);

        let DungeonServerMessage::LootResult {
            chest_id: 3,
            loot_index: 4,
            winner: None,
            rolls,
        } = decoded(&wire("0a 0300 04 00 00 00 01 4100 00 00"))
        else {
            panic!("expected a loot result without a winner")
        };
        assert_eq!(rolls[0].name, "A");
        assert_eq!(rolls[0].choice, LootRollChoice::Pass);
    }

    #[test]
    fn malformed_dungeon_replies_return_errors() {
        for payload in [
            "",
            "ff",
            "01 00 41",
            "02 0100 1e 01 4100 00 01 01",
            "09 0300 1e 01 04 00000000000000",
            "0e 0100 00 00 41",
            "0f0200030546000000050100",
        ] {
            assert!(decode_server(&wire(payload)).is_err(), "{payload}");
        }
    }
}
