//! Catalog presentation and server-authoritative title state for the native client.

use std::{
    collections::{HashMap, HashSet},
    time::{Duration, Instant},
};

use anyhow::{ensure, Context, Result};
use bevy::prelude::{Commands, Component, Resource, World};
use rose_data::AbilityType;
use rose_data_irose::decode_ability_type;
use rose_game_common::messages::{
    achievement::AchievementProgress, client::ClientMessage, server::ServerMessage, ClientEntityId,
};
use rose_network_common::{Packet, PacketError, PacketReader};
use rose_network_irose::{
    achievement_packets::{PacketClientAchievement, MAX_ACHIEVEMENT_STATUS_ENTRIES},
    common_packets::PacketReadEntityId,
    game_server_packets::ServerPackets,
};
use serde::Deserialize;

use crate::{
    asset_source::AssetDirectory,
    components::{ClientEntity, ClientEntityType},
    resources::{ClientEntityList, GameConnection},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Component)]
pub(crate) struct EquippedTitleIds {
    pub primary: u16,
    pub child: u16,
}

#[derive(Component, PartialEq, Eq)]
pub struct TitleBonuses(Vec<(AbilityType, i32)>);

impl TitleBonuses {
    pub(crate) fn as_slice(bonuses: Option<&Self>) -> &[(AbilityType, i32)] {
        bonuses.map_or(&[], |bonuses| &bonuses.0)
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum TitleCategory {
    #[default]
    Challenge,
    Event,
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum TitleGoal {
    Level { target: u32 },
    Friends { target: u32 },
    Kills { target: u32 },
    Manual,
}

#[derive(Default, Resource)]
pub struct TitleCatalog {
    available: bool,
    titles: HashMap<u16, Title>,
    rows: [Vec<(u16, usize)>; 2],
}

pub(crate) struct Title {
    pub parent_id: u16,
    pub name: String,
    pub description: String,
    pub color: [u8; 3],
    pub bonuses: Vec<(u16, i32)>,
    pub goal: Option<TitleGoal>,
}

#[derive(Deserialize)]
struct CatalogFile {
    format_version: u32,
    titles: Vec<TitleRow>,
}

#[derive(Deserialize)]
struct TitleRow {
    id: u16,
    category: TitleCategory,
    sort_order: u32,
    parent_id: u16,
    name: String,
    name_en: Option<String>,
    #[serde(default)]
    description: String,
    description_en: Option<String>,
    color: Option<String>,
    bonuses: Vec<(u16, i32)>,
    goal: Option<GoalRow>,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum GoalRow {
    Level {
        target: u32,
    },
    Friends {
        target: u32,
    },
    Kills {
        target: u32,
    },
    Manual {
        target: u32,
        item_id: u16,
    },
    #[serde(other)]
    Unsupported,
}

impl GoalRow {
    fn supported(self) -> Option<TitleGoal> {
        match self {
            Self::Level { target } if target > 0 => Some(TitleGoal::Level { target }),
            Self::Friends { target } if target > 0 => Some(TitleGoal::Friends { target }),
            Self::Kills { target } if target > 0 => Some(TitleGoal::Kills { target }),
            Self::Manual { target: 1, item_id } if item_id != 0 => Some(TitleGoal::Manual),
            _ => None,
        }
    }
}

fn display_text(original: String, english: Option<String>) -> String {
    english.filter(|text| !text.is_empty()).unwrap_or(original)
}

fn parse_color(text: &str) -> Option<[u8; 3]> {
    let hex = text.strip_prefix('#')?;
    if hex.len() != 6 || !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let [_, r, g, b] = u32::from_str_radix(hex, 16).ok()?.to_be_bytes();
    Some([r, g, b])
}

impl TitleCatalog {
    pub(crate) fn load(assets: AssetDirectory<'_>) -> Result<Self> {
        const FILE: &str = "achievements.json";
        let Some(bytes) = assets.read_optional(FILE)? else {
            return Ok(Self::default());
        };
        Self::from_json(&bytes).with_context(|| format!("loading {}", assets.describe(FILE)))
    }

    fn from_json(bytes: &[u8]) -> Result<Self> {
        let file: CatalogFile = serde_json::from_slice(bytes)?;
        ensure!(
            file.format_version == 1,
            "unsupported achievement catalog version"
        );
        let mut titles = HashMap::new();
        let mut categories = [Vec::new(), Vec::new()];
        for row in file.titles {
            let title = Title {
                parent_id: row.parent_id,
                name: display_text(row.name, row.name_en),
                description: display_text(row.description, row.description_en),
                color: row
                    .color
                    .as_deref()
                    .and_then(parse_color)
                    .unwrap_or([255; 3]),
                bonuses: row.bonuses,
                goal: row.goal.and_then(GoalRow::supported),
            };
            ensure!(
                row.id != 0 && titles.insert(row.id, title).is_none(),
                "invalid or duplicate title ID {}",
                row.id
            );
            categories[row.category as usize].push((row.sort_order, row.id));
        }
        let rows = categories.map(|mut category| {
            category.sort_unstable();
            ordered_rows(category, &titles)
        });
        Ok(Self {
            available: true,
            titles,
            rows,
        })
    }

    pub(crate) fn rows(&self, category: TitleCategory) -> &[(u16, usize)] {
        &self.rows[category as usize]
    }

    pub(crate) fn get(&self, id: u16) -> Option<&Title> {
        self.titles.get(&id)
    }

    pub(crate) fn equipped(&self, pair: EquippedTitleIds) -> [Option<&Title>; 2] {
        let primary = self.get(pair.primary).filter(|title| title.parent_id == 0);
        let child = primary.and_then(|_| {
            self.get(pair.child)
                .filter(|title| title.parent_id == pair.primary)
        });
        [primary, child]
    }

    fn bonuses(&self, pair: EquippedTitleIds) -> TitleBonuses {
        let [primary, child] = self.equipped(pair);
        if !primary.is_some_and(|title| title.goal.is_some()) {
            return TitleBonuses(Vec::new());
        }
        TitleBonuses(
            primary
                .into_iter()
                .chain(child.filter(|title| title.goal.is_some()))
                .flat_map(|title| &title.bonuses)
                .filter_map(|&(id, value)| {
                    decode_ability_type(usize::from(id)).map(|ability| (ability, value))
                })
                .collect(),
        )
    }
}

fn ordered_rows(sorted: Vec<(u32, u16)>, titles: &HashMap<u16, Title>) -> Vec<(u16, usize)> {
    let mut children = HashMap::<u16, Vec<u16>>::new();
    let in_category: HashSet<_> = sorted.iter().map(|&(_, id)| id).collect();
    for &(_, id) in &sorted {
        children.entry(titles[&id].parent_id).or_default().push(id);
    }
    let mut rows = Vec::with_capacity(sorted.len());
    let mut visited = HashSet::new();
    let mut stack = Vec::new();
    // As on the web, keep orphans at the top level and retain any rows in a cycle.
    let roots = sorted
        .iter()
        .filter(|&&(_, id)| !in_category.contains(&titles[&id].parent_id));
    for &(_, root) in roots.chain(&sorted) {
        stack.push((root, 0));
        while let Some((id, depth)) = stack.pop() {
            if visited.insert(id) {
                rows.push((id, depth));
                if let Some(children) = children.get(&id) {
                    stack.extend(children.iter().rev().map(|&id| (id, depth + 1)));
                }
            }
        }
    }
    rows
}

pub(super) fn encode_client(message: &ClientMessage) -> Option<Packet> {
    let packet = match *message {
        ClientMessage::AchievementStatusRequest => PacketClientAchievement::StatusRequest,
        ClientMessage::AchievementEquip { primary, child } => {
            PacketClientAchievement::Equip { primary, child }
        }
        _ => return None,
    };
    Some(Packet::from(&packet))
}

fn read_flag(reader: &mut PacketReader<'_>) -> Result<bool, PacketError> {
    match reader.read_u8()? {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(PacketError::InvalidPacket),
    }
}

fn read_progress(reader: &mut PacketReader<'_>) -> Result<AchievementProgress, PacketError> {
    Ok(AchievementProgress {
        id: reader.read_u16()?,
        progress: reader.read_u32()?,
        unlocked: read_flag(reader)?,
    })
}

pub(super) fn decode_server(packet: &Packet) -> Result<Option<ServerMessage>> {
    if packet.command != ServerPackets::Achievement as u16 {
        return Ok(None);
    }
    // PacketServerAchievement currently only provides the server-side writer.
    let mut reader = PacketReader::from(packet);
    let message = match reader.read_u8()? {
        0 => {
            let reset = read_flag(&mut reader)?;
            let count = usize::from(reader.read_u16()?);
            ensure!(
                count <= MAX_ACHIEVEMENT_STATUS_ENTRIES && packet.data.len() == 4 + 7 * count,
                PacketError::InvalidPacket
            );
            let entries = (0..count)
                .map(|_| read_progress(&mut reader))
                .collect::<Result<Vec<_>, _>>()?;
            ServerMessage::AchievementStatus { reset, entries }
        }
        1 => {
            ensure!(packet.data.len() == 8, PacketError::InvalidPacket);
            ServerMessage::AchievementProgress(read_progress(&mut reader)?)
        }
        2 => {
            ensure!(packet.data.len() == 7, PacketError::InvalidPacket);
            ServerMessage::AchievementEquipped {
                entity_id: reader.read_entity_id()?,
                primary: reader.read_u16()?,
                child: reader.read_u16()?,
            }
        }
        3 => {
            ensure!(packet.data.len() == 1, PacketError::InvalidPacket);
            ServerMessage::AchievementEquipRejected
        }
        _ => return Ok(None),
    };
    Ok(Some(message))
}

const EQUIP_REPLY_TIMEOUT: Duration = Duration::from_secs(5);

struct PendingChange {
    pair: EquippedTitleIds,
    sent: Instant,
}

#[derive(Default, Resource)]
pub struct TitleSession {
    zone_entity: Option<ClientEntityId>,
    progress: HashMap<u16, AchievementProgress>,
    has_status: bool,
    equipped: Option<EquippedTitleIds>,
    pending: Option<PendingChange>,
    error: Option<&'static str>,
}

impl TitleSession {
    pub(crate) fn progress(&self, id: u16) -> Option<AchievementProgress> {
        self.progress.get(&id).copied()
    }

    pub(crate) fn has_status(&self) -> bool {
        self.has_status
    }

    pub(crate) fn equipped_pair(&self) -> Option<EquippedTitleIds> {
        self.equipped
    }

    pub(crate) fn message(&self, catalog: &TitleCatalog) -> Option<&'static str> {
        self.error.or(if !catalog.available {
            Some("Title catalog unavailable.")
        } else if self.pending.is_some() {
            Some("Updating titles…")
        } else if !self.is_ready() {
            Some("Waiting for title data from the server…")
        } else {
            None
        })
    }

    pub(crate) fn leave_zone(&mut self) {
        self.zone_entity = None;
        self.has_status = false;
        self.equipped = None;
        self.pending = None;
        self.error = None;
    }

    pub(crate) fn join_zone(
        &mut self,
        id: ClientEntityId,
        catalog: Option<&TitleCatalog>,
        connection: &GameConnection,
    ) {
        self.leave_zone();
        self.zone_entity = Some(id);
        if catalog.is_some_and(|catalog| catalog.available) {
            connection
                .client_message_tx
                .send(ClientMessage::AchievementStatusRequest)
                .ok();
        }
    }

    pub(crate) fn receive_status(&mut self, reset: bool, entries: Vec<AchievementProgress>) {
        if self.zone_entity.is_none() {
            return;
        }
        if reset {
            self.progress.clear();
            self.has_status = true;
        }
        if self.has_status {
            self.progress
                .extend(entries.into_iter().map(|entry| (entry.id, entry)));
        }
    }

    pub(crate) fn receive_progress(&mut self, entry: AchievementProgress) -> bool {
        if self.zone_entity.is_none() {
            return false;
        }
        let previous = self.progress.insert(entry.id, entry);
        entry.unlocked && !previous.is_some_and(|entry| entry.unlocked)
    }

    pub(crate) fn receive_equipped(&mut self, id: ClientEntityId, pair: EquippedTitleIds) {
        if self.zone_entity == Some(id) {
            self.equipped = Some(pair);
            if self
                .pending
                .as_ref()
                .is_some_and(|change| change.pair == pair)
            {
                self.pending = None;
            }
        }
    }

    pub(crate) fn receive_rejected(&mut self) {
        if self.pending.take().is_some() {
            self.error = Some("The server rejected the title change.");
        }
    }

    pub(crate) fn refresh_if_timed_out(&mut self, connection: &GameConnection, now: Instant) {
        if self
            .pending
            .as_ref()
            .is_some_and(|change| now.saturating_duration_since(change.sent) >= EQUIP_REPLY_TIMEOUT)
        {
            // Re-read the authoritative state, never retry the mutation.
            self.pending = None;
            self.equipped = None;
            self.has_status = false;
            self.error = Some("No reply to the title change. Refreshing titles from the server.");
            connection
                .client_message_tx
                .send(ClientMessage::AchievementStatusRequest)
                .ok();
        }
    }

    fn is_ready(&self) -> bool {
        self.zone_entity.is_some() && self.has_status && self.equipped.is_some()
    }

    fn selectable_pair(&self, catalog: &TitleCatalog, id: u16) -> Option<EquippedTitleIds> {
        let unlocked = |id| self.progress(id).is_some_and(|entry| entry.unlocked);
        let title = catalog
            .get(id)
            .filter(|title| title.goal.is_some() && unlocked(id))?;
        if title.parent_id == 0 {
            Some(EquippedTitleIds {
                primary: id,
                child: 0,
            })
        } else {
            let primary = title.parent_id;
            catalog.get(primary).filter(|parent| {
                parent.parent_id == 0 && parent.goal.is_some() && unlocked(primary)
            })?;
            Some(EquippedTitleIds { primary, child: id })
        }
    }

    pub(crate) fn can_equip(&self, catalog: &TitleCatalog, id: u16) -> bool {
        self.is_ready()
            && self.pending.is_none()
            && self
                .selectable_pair(catalog, id)
                .is_some_and(|pair| Some(pair) != self.equipped)
    }

    pub(crate) fn can_remove(&self) -> bool {
        self.is_ready()
            && self.pending.is_none()
            && self.equipped != Some(EquippedTitleIds::default())
    }

    pub(crate) fn equip(&mut self, catalog: &TitleCatalog, id: u16, connection: &GameConnection) {
        if self.is_ready() && self.pending.is_none() {
            if let Some(pair) = self
                .selectable_pair(catalog, id)
                .filter(|&pair| Some(pair) != self.equipped)
            {
                self.request_change(pair, connection);
            }
        }
    }

    pub(crate) fn remove(&mut self, connection: &GameConnection) {
        if self.can_remove() {
            self.request_change(EquippedTitleIds::default(), connection);
        }
    }

    fn request_change(&mut self, pair: EquippedTitleIds, connection: &GameConnection) {
        match connection
            .client_message_tx
            .send(ClientMessage::AchievementEquip {
                primary: pair.primary,
                child: pair.child,
            }) {
            Ok(()) => {
                self.error = None;
                self.pending = Some(PendingChange {
                    pair,
                    sent: Instant::now(),
                });
            }
            Err(_) => self.error = Some("Not connected to the game server."),
        }
    }
}

/// Returns whether this acknowledgement was addressed to the local player.
pub(crate) fn queue_equipped(
    commands: &mut Commands,
    entities: &ClientEntityList,
    entity_id: ClientEntityId,
    pair: EquippedTitleIds,
) -> bool {
    let Some(entity) = entities.client_entities.get(entity_id.0).copied().flatten() else {
        return false;
    };
    let is_player =
        entities.player_entity == Some(entity) && entities.player_entity_id == Some(entity_id);
    // Resolve the Bevy entity now, but apply only after a same-batch spawn has inserted its components.
    commands.add(move |world: &mut World| {
        let bonuses = if is_player {
            world
                .get_resource::<TitleCatalog>()
                .map(|catalog| catalog.bonuses(pair))
        } else {
            None
        };
        let Some(mut entity) = world.get_entity_mut(entity) else {
            return;
        };
        if !entity.get::<ClientEntity>().is_some_and(|client| {
            client.id == entity_id && client.entity_type == ClientEntityType::Character
        }) {
            return;
        }
        if entity.get::<EquippedTitleIds>() != Some(&pair) {
            entity.insert(pair);
        }
        if let Some(bonuses) =
            bonuses.filter(|bonuses| entity.get::<TitleBonuses>() != Some(bonuses))
        {
            // Replacing with an empty list also triggers recalculation on unequip.
            entity.insert(bonuses);
        }
    });
    is_player
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use bevy::{
        ecs::system::CommandQueue,
        prelude::{in_state, App, IntoSystemConfigs, PreUpdate, Update, Vec3},
    };
    use rose_data::{WorldTicks, ZoneId};
    use rose_file_readers::{HostFilesystemDevice, VirtualFilesystem};
    use rose_game_common::components::{
        AbilityValues, BasicStats, CharacterGender, CharacterInfo, Equipment, ExperiencePoints,
        HealthPoints, Level, ManaPoints, MoveMode, MoveSpeed, SkillList, SkillPoints, StatPoints,
        StatusEffects, Team,
    };
    use rose_network_irose::achievement_packets::PacketServerAchievement;

    use super::*;
    use crate::{
        asset_source::SHARED_CATALOGS_PREFIX,
        components::PlayerCharacter,
        events::{
            BankEvent, ChatboxEvent, ClientEntityEvent, GameConnectionEvent, LoadZoneEvent,
            MessageBoxEvent, PartyEvent, PersonalStoreEvent, PlayerCommandEvent, QuestTriggerEvent,
            UseItemEvent,
        },
        resources::AppState,
        rosebrowser_features::{self, test_pack, RoseBrowserEvent},
        systems::{ability_values_system, game_connection_system},
        FilesystemConfig,
    };

    const ICE_KING: u16 = 14;
    const PLAYER_ID: ClientEntityId = ClientEntityId(42);
    const NO_TITLES: EquippedTitleIds = EquippedTitleIds {
        primary: 0,
        child: 0,
    };
    const KING_PAIR: EquippedTitleIds = EquippedTitleIds {
        primary: ICE_KING,
        child: 15,
    };
    const CATALOG: &[u8] = br##"{"format_version":1,"titles":[
        {"id":14,"name":"Original","name_en":"Ice King","description_en":"Defeat Behemoth.","color":"#FFE47A","category":"challenge","sort_order":4,"parent_id":0,"bonuses":[[10,11]],"goal":{"kind":"level","target":5}},
        {"id":15,"name":"Heir","category":"challenge","sort_order":1,"parent_id":14,"bonuses":[[38,100]],"goal":{"kind":"manual","target":1,"item_id":4091}},
        {"id":16,"name":"Unavailable","category":"challenge","sort_order":2,"parent_id":14,"bonuses":[[38,200]],"goal":null},
        {"id":17,"name":"Orphan","category":"challenge","sort_order":3,"parent_id":1,"bonuses":[[38,300]],"goal":{"kind":"friends","target":10}},
        {"id":20,"name":"Traveler","category":"event","sort_order":1,"parent_id":0,"bonuses":[],"goal":{"kind":"future"}}
    ]}"##;

    fn unlocked(id: u16) -> AchievementProgress {
        AchievementProgress {
            id,
            progress: 10,
            unlocked: true,
        }
    }

    fn equipped_packet(entity_id: ClientEntityId, primary: u16, child: u16) -> Packet {
        Packet::try_from(&PacketServerAchievement::Equipped {
            entity_id,
            primary,
            child,
        })
        .unwrap()
    }

    #[test]
    fn game_route_round_trips_the_existing_achievement_protocol() -> Result<()> {
        let packet = equipped_packet(PLAYER_ID, ICE_KING, 0x1234);
        assert!(matches!(
            rosebrowser_features::decode_server(&packet)?,
            Some(ServerMessage::AchievementEquipped {
                entity_id: PLAYER_ID,
                primary: ICE_KING,
                child: 0x1234
            })
        ));
        assert!(rosebrowser_features::decode_server(&Packet {
            command: packet.command,
            data: packet.data.slice(..6),
        })
        .is_err());
        let entries = [unlocked(ICE_KING), unlocked(15)];
        let snapshot = Packet::try_from(&PacketServerAchievement::Status {
            reset: true,
            entries: &entries,
        })?;
        assert!(matches!(
            rosebrowser_features::decode_server(&snapshot)?,
            Some(ServerMessage::AchievementStatus { reset: true, entries: decoded }) if decoded == entries
        ));
        let progress = Packet::try_from(&PacketServerAchievement::Progress(entries[0]))?;
        assert!(matches!(
            rosebrowser_features::decode_server(&progress)?,
            Some(ServerMessage::AchievementProgress(decoded)) if decoded == entries[0]
        ));
        let rejected = Packet::try_from(&PacketServerAchievement::EquipRejected)?;
        assert!(matches!(
            rosebrowser_features::decode_server(&rejected)?,
            Some(ServerMessage::AchievementEquipRejected)
        ));
        for malformed in [
            &[0, 0, 1, 0][..],          // Entry count does not match the packet length.
            &[0, 2, 0, 0],              // Invalid reset flag.
            &[1, 14, 0, 1, 0, 0, 0, 2], // Invalid unlock flag.
            &[3, 0],                    // Trailing byte on rejection.
        ] {
            let mut writer = rose_network_common::PacketWriter::new(0x7f4);
            for &byte in malformed {
                writer.write_u8(byte);
            }
            assert!(rosebrowser_features::decode_server(&writer.into()).is_err());
        }
        for (request, expected) in [
            (
                ClientMessage::AchievementStatusRequest,
                PacketClientAchievement::StatusRequest,
            ),
            (
                ClientMessage::AchievementEquip {
                    primary: ICE_KING,
                    child: 15,
                },
                PacketClientAchievement::Equip {
                    primary: ICE_KING,
                    child: 15,
                },
            ),
            (
                ClientMessage::AchievementEquip {
                    primary: 0,
                    child: 0,
                },
                PacketClientAchievement::Equip {
                    primary: 0,
                    child: 0,
                },
            ),
        ] {
            let packet = rosebrowser_features::encode_client(&request).unwrap();
            assert_eq!(PacketClientAchievement::try_from(&packet)?, expected);
        }
        Ok(())
    }

    #[test]
    fn packed_title_catalog_combines_only_active_titles_in_the_equipped_branch() -> Result<()> {
        let path = format!("{SHARED_CATALOGS_PREFIX}/achievements.json");
        let vfs = test_pack::vfs(&[(&path, CATALOG)]);
        let catalog = TitleCatalog::load(AssetDirectory::Packed(&vfs, SHARED_CATALOGS_PREFIX))?;
        assert_eq!(
            catalog.rows(TitleCategory::Challenge),
            [(17, 0), (14, 0), (15, 1), (16, 1)]
        );
        assert_eq!(catalog.rows(TitleCategory::Event), [(20, 0)]);
        assert!(catalog.get(20).unwrap().goal.is_none());
        let [primary, child] = catalog.equipped(KING_PAIR).map(Option::unwrap);
        assert_eq!(
            (&*primary.name, &*primary.description, primary.color),
            ("Ice King", "Defeat Behemoth.", [255, 228, 122])
        );
        assert_eq!(child.name, "Heir");
        assert_eq!(
            catalog.bonuses(KING_PAIR).0,
            [(AbilityType::Strength, 11), (AbilityType::MaxHealth, 100)]
        );
        for child in [0, ICE_KING, 16, 17] {
            assert_eq!(
                catalog
                    .bonuses(EquippedTitleIds {
                        primary: ICE_KING,
                        child
                    })
                    .0,
                [(AbilityType::Strength, 11)]
            );
        }
        for (primary, child) in [(0, 15), (15, 0)] {
            assert!(catalog
                .bonuses(EquippedTitleIds { primary, child })
                .0
                .is_empty());
        }
        let old_pack = test_pack::vfs(&[]);
        let catalog =
            TitleCatalog::load(AssetDirectory::Packed(&old_pack, SHARED_CATALOGS_PREFIX))?;
        assert!(catalog.bonuses(KING_PAIR).0.is_empty());
        assert_eq!(
            TitleSession::default().message(&catalog),
            Some("Title catalog unavailable.")
        );
        Ok(())
    }

    #[test]
    fn progress_and_equipment_wait_for_the_server_and_refresh_on_timeout() -> Result<()> {
        let catalog = TitleCatalog::from_json(CATALOG)?;
        let (client_message_tx, mut outgoing) = tokio::sync::mpsc::unbounded_channel();
        let connection = GameConnection {
            client_message_tx,
            server_message_rx: crossbeam_channel::never(),
        };
        let mut titles = TitleSession::default();
        titles.join_zone(PLAYER_ID, Some(&TitleCatalog::default()), &connection);
        assert!(outgoing.try_recv().is_err());
        titles.join_zone(PLAYER_ID, Some(&catalog), &connection);
        assert!(matches!(
            outgoing.try_recv()?,
            ClientMessage::AchievementStatusRequest
        ));
        titles.receive_status(false, vec![unlocked(ICE_KING)]);
        assert!(titles.progress(ICE_KING).is_none());
        titles.receive_status(true, vec![unlocked(15)]);
        titles.receive_equipped(ClientEntityId(43), KING_PAIR);
        assert!(titles.equipped_pair().is_none());
        titles.receive_equipped(PLAYER_ID, NO_TITLES);
        assert!(
            !titles.can_equip(&catalog, 15),
            "a child requires an unlocked parent"
        );
        titles.receive_status(false, vec![unlocked(ICE_KING), unlocked(16)]);
        assert!(
            !titles.receive_progress(unlocked(15)),
            "a snapshot unlock does not notify twice"
        );
        assert!(
            !titles.can_equip(&catalog, 16),
            "an unavailable title cannot be equipped"
        );
        assert!(titles.can_equip(&catalog, 15));
        titles.equip(&catalog, 15, &connection);
        titles.equip(&catalog, ICE_KING, &connection);
        assert_eq!(titles.equipped_pair(), Some(NO_TITLES));
        assert!(matches!(
            outgoing.try_recv()?,
            ClientMessage::AchievementEquip {
                primary: ICE_KING,
                child: 15
            }
        ));
        assert!(
            outgoing.try_recv().is_err(),
            "only one change can be pending"
        );
        titles.receive_rejected();
        assert_eq!(titles.equipped_pair(), Some(NO_TITLES));
        assert_eq!(
            titles.message(&catalog),
            Some("The server rejected the title change.")
        );
        titles.equip(&catalog, 15, &connection);
        assert!(matches!(
            outgoing.try_recv()?,
            ClientMessage::AchievementEquip {
                primary: ICE_KING,
                child: 15
            }
        ));
        titles.receive_equipped(PLAYER_ID, KING_PAIR);
        assert_eq!(titles.equipped_pair(), Some(KING_PAIR));
        assert!(!titles.can_equip(&catalog, 15));
        titles.remove(&connection);
        assert!(matches!(
            outgoing.try_recv()?,
            ClientMessage::AchievementEquip {
                primary: 0,
                child: 0
            }
        ));
        assert_eq!(titles.equipped_pair(), Some(KING_PAIR));
        let expires = titles.pending.as_ref().unwrap().sent + EQUIP_REPLY_TIMEOUT;
        titles.refresh_if_timed_out(&connection, expires);
        assert!(matches!(
            outgoing.try_recv()?,
            ClientMessage::AchievementStatusRequest
        ));
        assert!(outgoing.try_recv().is_err(), "never retry the mutation");
        assert!(!titles.can_remove());
        titles.receive_status(true, vec![unlocked(ICE_KING)]);
        titles.receive_equipped(PLAYER_ID, NO_TITLES);
        assert!(
            titles.progress(15).is_none(),
            "new snapshot replaces prior data"
        );
        assert!(titles.can_equip(&catalog, ICE_KING));
        titles.leave_zone();
        titles.receive_status(true, vec![]);
        titles.receive_equipped(PLAYER_ID, KING_PAIR);
        assert!(!titles.has_status() && titles.equipped_pair().is_none());
        Ok(())
    }

    #[test]
    fn world_titles_follow_the_spawned_character_not_a_reused_id() {
        let mut world = World::new();
        let mut queue = CommandQueue::default();
        let mut entities = ClientEntityList::default();
        let mut commands = Commands::new(&mut queue, &world);
        let remote_id = ClientEntityId(40);
        assert!(!queue_equipped(
            &mut commands,
            &entities,
            remote_id,
            KING_PAIR
        ));
        let remote = commands
            .spawn(ClientEntity::new(remote_id, ClientEntityType::Character))
            .id();
        entities.add(remote_id, remote);
        queue.apply(&mut world);
        assert!(
            world.get::<EquippedTitleIds>(remote).is_none(),
            "do not retain an early packet for an unknown avatar"
        );

        let mut commands = Commands::new(&mut queue, &world);
        assert!(!queue_equipped(
            &mut commands,
            &entities,
            remote_id,
            KING_PAIR
        ));
        let recycled_id = ClientEntityId(41);
        let old = commands
            .spawn(ClientEntity::new(recycled_id, ClientEntityType::Character))
            .id();
        entities.add(recycled_id, old);
        queue_equipped(&mut commands, &entities, recycled_id, KING_PAIR);
        commands.entity(old).despawn();
        let new = commands
            .spawn(ClientEntity::new(recycled_id, ClientEntityType::Character))
            .id();
        entities.add(recycled_id, new);
        let npc_id = ClientEntityId(43);
        let npc = commands
            .spawn(ClientEntity::new(npc_id, ClientEntityType::Npc))
            .id();
        entities.add(npc_id, npc);
        queue_equipped(&mut commands, &entities, npc_id, KING_PAIR);
        queue.apply(&mut world);
        assert_eq!(world.get::<EquippedTitleIds>(remote), Some(&KING_PAIR));
        assert!(world.get::<EquippedTitleIds>(new).is_none());
        assert!(world.get::<EquippedTitleIds>(npc).is_none());
        assert!(world.get::<TitleBonuses>(remote).is_none());

        queue_equipped(
            &mut Commands::new(&mut queue, &world),
            &entities,
            remote_id,
            NO_TITLES,
        );
        queue.apply(&mut world);
        assert_eq!(world.get::<EquippedTitleIds>(remote), Some(&NO_TITLES));
    }

    #[test]
    #[ignore = "requires the extracted assets under rosebrowser/client/data"]
    fn ice_king_adds_22_max_hp_on_join_and_drops_on_unequip() -> Result<()> {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let filesystem = FilesystemConfig {
            shared_catalogs: root.join("rose-offline/rose-data-json/content"),
            client_catalogs: root.join("rosebrowser/content"),
            ..Default::default()
        };
        let catalog = TitleCatalog::load(filesystem.shared_assets())?;
        let vfs = VirtualFilesystem::new(vec![Box::new(HostFilesystemDevice::new(
            root.join("rosebrowser/client/data"),
        ))]);
        let data = crate::load_game_data_irose(&filesystem, &vfs)?;
        let info = CharacterInfo {
            name: "Title fixture".into(),
            gender: CharacterGender::Male,
            race: 0,
            birth_stone: 0,
            job: 322,
            face: 0,
            hair: 0,
            rank: 0,
            fame: 0,
            fame_b: 0,
            fame_g: 0,
            revive_zone_id: ZoneId::new(1).unwrap(),
            revive_position: Vec3::ZERO,
            unique_id: 1,
        };
        let level = Level::new(165);
        let basic = BasicStats {
            strength: 267,
            ..Default::default()
        };
        let equipment = Equipment::default();
        let skills = SkillList::default();
        let status = StatusEffects::default();
        let abilities = data
            .ability_value_calculator
            .calculate(&info, &level, &equipment, &basic, &skills, &status);
        assert_eq!(abilities.get_max_health(), 2770);
        let max_mp = abilities.get_max_mana();
        let move_speed = MoveSpeed::new(abilities.get_run_speed());

        let (server_tx, server_message_rx) = crossbeam_channel::unbounded();
        let (client_message_tx, mut outgoing) = tokio::sync::mpsc::unbounded_channel();
        let mut app = App::new();
        app.add_state::<AppState>()
            .insert_resource(data)
            .insert_resource(catalog)
            .init_resource::<ClientEntityList>()
            .init_resource::<TitleSession>()
            .insert_resource(GameConnection {
                client_message_tx,
                server_message_rx,
            })
            .add_event::<BankEvent>()
            .add_event::<ChatboxEvent>()
            .add_event::<ClientEntityEvent>()
            .add_event::<GameConnectionEvent>()
            .add_event::<LoadZoneEvent>()
            .add_event::<MessageBoxEvent>()
            .add_event::<PartyEvent>()
            .add_event::<PersonalStoreEvent>()
            .add_event::<PlayerCommandEvent>()
            .add_event::<QuestTriggerEvent>()
            .add_event::<RoseBrowserEvent>()
            .add_event::<UseItemEvent>()
            .add_systems(PreUpdate, game_connection_system)
            .add_systems(
                Update,
                ability_values_system.run_if(in_state(AppState::Game)),
            );
        let player = app
            .world
            .spawn((
                PlayerCharacter,
                info,
                level,
                basic,
                equipment,
                skills,
                status,
                abilities,
                MoveMode::Run,
                move_speed,
            ))
            .id();
        app.world.resource_mut::<ClientEntityList>().player_entity = Some(player);
        let check_hp = |app: &App, current, max| {
            assert_eq!(app.world.get::<HealthPoints>(player).unwrap().hp, current);
            assert_eq!(
                app.world
                    .get::<AbilityValues>(player)
                    .unwrap()
                    .get_max_health(),
                max
            );
        };
        let equip = |entity_id, primary| -> Result<()> {
            let packet = equipped_packet(entity_id, primary, 0);
            server_tx.send(rosebrowser_features::decode_server(&packet)?.unwrap())?;
            Ok(())
        };

        server_tx.send(ServerMessage::JoinZone {
            entity_id: PLAYER_ID,
            experience_points: ExperiencePoints::new(0),
            team: Team::default_character(),
            health_points: HealthPoints::new(2792),
            mana_points: ManaPoints::new(max_mp),
            world_ticks: WorldTicks(0),
            craft_rate: 0,
            world_price_rate: 0,
            item_price_rate: 0,
            town_price_rate: 0,
        })?;
        equip(PLAYER_ID, ICE_KING)?;
        let snapshot = Packet::try_from(&PacketServerAchievement::Status {
            reset: true,
            entries: &[unlocked(ICE_KING)],
        })?;
        server_tx.send(rosebrowser_features::decode_server(&snapshot)?.unwrap())?;
        app.update();
        check_hp(&app, 2792, 2792);
        assert!(matches!(
            outgoing.try_recv()?,
            ClientMessage::AchievementStatusRequest
        ));
        let equipped = EquippedTitleIds {
            primary: ICE_KING,
            child: 0,
        };
        let session = app.world.resource::<TitleSession>();
        assert_eq!(session.equipped_pair(), Some(equipped));
        assert!(session.can_remove());
        assert_eq!(app.world.get::<EquippedTitleIds>(player), Some(&equipped));

        equip(ClientEntityId(43), 0)?;
        server_tx.send(ServerMessage::UpdateLevel {
            entity_id: PLAYER_ID,
            level: Level::new(166),
            experience_points: ExperiencePoints::new(0),
            stat_points: StatPoints::new(0),
            skill_points: SkillPoints::new(0),
        })?;
        app.update();
        check_hp(&app, 2803, 2803);
        assert_eq!(
            app.world.get::<ManaPoints>(player).unwrap().mp,
            app.world
                .get::<AbilityValues>(player)
                .unwrap()
                .get_max_mana()
        );

        equip(PLAYER_ID, 0)?;
        app.update();
        check_hp(&app, 2781, 2781);
        assert_eq!(app.world.get::<EquippedTitleIds>(player), Some(&NO_TITLES));
        assert!(!app.world.resource::<TitleSession>().can_remove());
        equip(PLAYER_ID, ICE_KING)?;
        app.update();
        check_hp(&app, 2781, 2803); // Equipping the title cannot heal the player.
        Ok(())
    }
}
