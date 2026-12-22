use std::{sync::OnceLock, time::Duration};

use bevy::prelude::{
    App, Commands, Entity, EventReader, OnExit, Query, Res, ResMut, Resource, Time, World,
};
use bevy_egui::{egui, EguiContexts};
use rose_data::{
    BaseItemData, Item, ItemClass, ItemDatabase, ItemReference, ItemType, PetDatabase,
    PetEquipmentSlot, PetSkillKind,
};
use rose_game_common::{
    components::{Inventory, InventoryPageType, ItemSlot, MoveSpeed},
    messages::{
        client::ClientMessage,
        pet::{PetData, PetError, PetMessage, PetRequest, PetState, PET_SLOT_COUNT},
        server::ServerMessage,
        ClientEntityId,
    },
};
use rose_network_common::Packet;
use rose_network_irose::{
    game_server_packets::ServerPackets,
    pet_packets::{read_pet_reply, PacketClientPet},
};
use tokio::sync::mpsc::WeakUnboundedSender;

use super::RoseBrowserEvent;
use crate::{
    components::ClientEntityName,
    resources::{AppState, ClientEntityList, GameConnection, GameData},
    ui::{rose_style, ui_add_item_tooltip, UiStateWindows},
    Config,
};

#[cfg(feature = "rmlui")]
mod rml;
mod visuals;

use visuals::{attach_appearance, WorldPet};

pub(super) fn encode_client(message: &ClientMessage) -> Option<Packet> {
    match message {
        ClientMessage::Pet(request) => Some(Packet::from(&PacketClientPet {
            request: request.clone(),
        })),
        _ => None,
    }
}

pub(super) fn decode_server(packet: &Packet) -> anyhow::Result<Option<ServerMessage>> {
    if packet.command != ServerPackets::PetReply as u16 {
        return Ok(None);
    }
    Ok(Some(ServerMessage::Pet(read_pet_reply(packet)?)))
}

pub(super) fn is_message(message: &ServerMessage) -> bool {
    matches!(message, ServerMessage::Pet(_))
}

pub(super) fn install(app: &mut App) {
    visuals::install(app);
    app.init_resource::<PetUiState>()
        .add_systems(OnExit(AppState::Game), reset_ui);
}

fn find_actor(entities: &ClientEntityList, id: ClientEntityId) -> Option<Entity> {
    entities.client_entities.get(id.0).copied().flatten()
}

/// Handle 0x84/0x85 at packet receipt, before reading another packet. Capture the
/// Bevy entity (including its generation), not an ID that can be reused later in
/// the same batch. Return true even if that actor is no longer visible.
pub(crate) fn queue_world_message(
    commands: &mut Commands,
    entities: &ClientEntityList,
    message: &PetMessage,
) -> bool {
    match message {
        PetMessage::Appearance(appearance) => {
            if let Some(entity) = find_actor(entities, appearance.entity_id) {
                let appearance = appearance.clone();
                commands.add(move |world: &mut World| attach_appearance(world, entity, appearance));
            }
        }
        &PetMessage::Motion {
            entity_id,
            kind,
            id,
        } => {
            if let Some(entity) = find_actor(entities, entity_id) {
                commands.add(move |world: &mut World| {
                    visuals::attach_motion(world, entity, entity_id, kind, id);
                });
            }
        }
        _ => return false,
    }
    true
}

struct TimedPet {
    data: PetData,
    received_at: Duration,
}

impl TimedPet {
    fn remaining(&self, seconds: u32, now: Duration) -> u32 {
        let elapsed = now.saturating_sub(self.received_at).as_secs();
        seconds.saturating_sub(u32::try_from(elapsed).unwrap_or(u32::MAX))
    }
}

#[derive(Default)]
struct Roster {
    slots: [Option<TimedPet>; PET_SLOT_COUNT],
    pouches: [Vec<Option<Item>>; PET_SLOT_COUNT],
    selected: Option<u8>,
    listed: bool,
}

impl Roster {
    fn timed(&self, slot: u8) -> Option<&TimedPet> {
        self.slots.get(usize::from(slot))?.as_ref()
    }

    fn get(&self, slot: u8) -> Option<&PetData> {
        self.timed(slot).map(|pet| &pet.data)
    }

    fn selected(&self) -> Option<&TimedPet> {
        self.timed(self.selected?)
    }

    fn pouch(&self, pet: &PetData) -> &[Option<Item>] {
        &self.pouches[usize::from(pet.slot)]
    }

    fn store(&mut self, pet: &PetData, now: Duration) {
        if let Some(slot) = self.slots.get_mut(usize::from(pet.slot)) {
            *slot = Some(TimedPet {
                data: pet.clone(),
                received_at: now,
            });
        }
    }

    fn select_existing(&mut self) {
        if self.selected.and_then(|slot| self.get(slot)).is_none() {
            self.selected = self.slots.iter().flatten().next().map(|pet| pet.data.slot);
        }
    }

    fn replace(&mut self, pets: &[PetData], now: Duration) {
        self.slots = Default::default();
        // OpenWindow sends fresh pouch snapshots after List.
        self.pouches = Default::default();
        for pet in pets {
            self.store(pet, now);
        }
        self.select_existing();
        self.listed = true;
    }

    fn free_slot(&self) -> Option<u8> {
        self.slots.iter().position(Option::is_none).map(|i| i as u8)
    }

    fn has_active_pet(&self) -> bool {
        self.slots
            .iter()
            .flatten()
            .any(|pet| pet.data.state == PetState::WithOwner)
    }
}

#[derive(Default, Resource)]
pub(super) struct PetCatalog(OnceLock<Option<PetDatabase>>);

impl PetCatalog {
    fn cached(&self) -> Option<&PetDatabase> {
        self.0.get()?.as_ref()
    }

    fn get(&self, config: &Config) -> Option<&PetDatabase> {
        self.0
            .get_or_init(|| {
                match config
                    .filesystem
                    .shared_assets()
                    .read_json::<PetDatabase>("pets.json")
                {
                    Ok(catalog) => Some(catalog.build_index()),
                    Err(error) => {
                        log::warn!("Could not load pet catalog: {error:#}");
                        None
                    }
                }
            })
            .as_ref()
    }
}

#[derive(Default, Resource)]
pub(super) struct PetUiState {
    catalog: PetCatalog,
    panel: Panel,
    #[cfg(feature = "rmlui")]
    rml: rml::State,
}

#[derive(Default)]
struct Panel {
    player: Option<Entity>,
    connection: Option<WeakUnboundedSender<ClientMessage>>,
    open: bool,
    roster: Roster,
    confirmation: Option<Confirmation>,
    pending: Option<(ExpectedReply, Duration)>,
    notice: Option<(bool, String)>,
}

#[derive(Debug)]
enum ExpectedReply {
    Hatch { slot: u8, name: String },
    Rename { slot: u8, name: String },
    Explore { slot: u8 },
    Sale { slot: u8 },
}

impl Panel {
    fn start_session(&mut self, session: Option<(&GameConnection, Entity)>) -> bool {
        if let Some((connection, player)) = session {
            if self.player == Some(player)
                && self
                    .connection
                    .as_ref()
                    .and_then(WeakUnboundedSender::upgrade)
                    .is_some_and(|tx| tx.same_channel(&connection.client_message_tx))
            {
                return false;
            }
        } else if self.player.is_none() {
            return false;
        }
        *self = Self {
            player: session.map(|(_, player)| player),
            connection: session.map(|(connection, _)| connection.client_message_tx.downgrade()),
            ..Default::default()
        };
        true
    }

    fn apply(&mut self, action: Action, connection: &GameConnection) {
        match action {
            Action::Send(request) => {
                self.notice = None;
                self.send(connection, request);
            }
            Action::Confirm(confirmation) => self.confirmation = Some(confirmation),
        }
    }

    fn finish_confirmation(
        &mut self,
        choice: ConfirmationChoice,
        connection: &GameConnection,
        now: Duration,
    ) {
        self.confirmation = None;
        if let ConfirmationChoice::Send(request, expected) = choice {
            self.notice = None;
            if self.send(connection, request) {
                self.pending = Some((expected, now));
            }
        }
    }

    fn send(&mut self, connection: &GameConnection, request: PetRequest) -> bool {
        if connection
            .client_message_tx
            .send(ClientMessage::Pet(request))
            .is_ok()
        {
            true
        } else {
            self.notice = Some((true, "Disconnected from the game server.".into()));
            false
        }
    }

    fn refresh(&mut self, connection: &GameConnection) {
        self.roster.listed = false;
        self.send(connection, PetRequest::OpenWindow);
    }

    fn set_open(&mut self, open: bool, connection: &GameConnection) {
        if open == self.open {
            return;
        }
        self.open = open;
        if open {
            self.refresh(connection);
        } else {
            self.confirmation = None;
            self.send(connection, PetRequest::CloseWindow);
        }
    }

    fn receive(
        &mut self,
        message: &PetMessage,
        now: Duration,
        items: &ItemDatabase,
        catalog: Option<&PetDatabase>,
    ) {
        match message {
            PetMessage::List { pets } => self.roster.replace(pets, now),
            PetMessage::Update { pet } => self.update(pet, now),
            PetMessage::Pouch { pet_slot, items } => {
                if let Some(pouch) = self.roster.pouches.get_mut(usize::from(*pet_slot)) {
                    pouch.clone_from(items);
                }
            }
            PetMessage::Error { error } => {
                // Error has no request id; do not infer a local state change from it.
                self.pending = None;
                self.notice = Some((true, error_text(*error).into()));
            }
            PetMessage::NameChecked { name, valid } => {
                self.notice = Some((
                    !*valid,
                    if *valid {
                        format!("The server accepts the name {name}.")
                    } else {
                        error_text(PetError::InvalidName).into()
                    },
                ));
            }
            PetMessage::EmotionLearned { pet_slot, emotion } => {
                let emotion = catalog
                    .and_then(|db| db.get_emotion(*emotion))
                    .map_or_else(|| format!("emotion #{emotion}"), |data| data.name.clone());
                self.notice = Some((
                    false,
                    format!("{} learned {emotion}.", self.pet_name(*pet_slot)),
                ));
            }
            PetMessage::SkillLearned { pet_slot, skill } => {
                let skill = catalog
                    .and_then(|db| db.get_skill(*skill))
                    .map_or_else(|| format!("skill #{skill}"), |data| data.name.clone());
                self.notice = Some((
                    false,
                    format!("{} learned {skill}.", self.pet_name(*pet_slot)),
                ));
            }
            PetMessage::ExploreReturned { pet_slot, item } => {
                let loot = item.as_ref().map_or_else(
                    || "empty-handed".into(),
                    |item| format!("with {}", item_label(items, item)),
                );
                self.notice = Some((
                    false,
                    format!("{} returned {loot}.", self.pet_name(*pet_slot)),
                ));
            }
            PetMessage::Sold {
                pet_slot,
                item,
                money,
            } => {
                if matches!(&self.pending, Some((ExpectedReply::Sale { slot }, _)) if slot == pet_slot)
                {
                    self.pending = None;
                }
                self.notice = Some((
                    false,
                    format!(
                        "{} sold {} for {money} zuly.",
                        self.pet_name(*pet_slot),
                        item_label(items, item)
                    ),
                ));
            }
            PetMessage::Appearance(_) | PetMessage::Motion { .. } => {}
        }
    }

    fn pet_name(&self, slot: u8) -> &str {
        self.roster
            .get(slot)
            .map_or("Your pet", |pet| pet.name.as_str())
    }

    fn update(&mut self, pet: &PetData, now: Duration) {
        if usize::from(pet.slot) >= PET_SLOT_COUNT {
            return;
        }
        let previous = self.roster.get(pet.slot);
        let mut completed = true;
        let notice = match self.pending.as_ref().map(|(reply, _)| reply) {
            Some(ExpectedReply::Hatch { slot, name })
                if previous.is_none() && *slot == pet.slot && *name == pet.name =>
            {
                self.roster.selected = Some(pet.slot);
                Some(if pet.state == PetState::Deposited {
                    format!("{} hatched and is in Sicru's care.", pet.name)
                } else {
                    format!("{} hatched!", pet.name)
                })
            }
            Some(ExpectedReply::Rename { slot, name })
                if *slot == pet.slot && *name == pet.name =>
            {
                Some(format!("Pet renamed to {}.", pet.name))
            }
            Some(ExpectedReply::Explore { slot })
                if *slot == pet.slot && pet.state == PetState::Exploring =>
            {
                Some(format!("{} left to explore.", pet.name))
            }
            _ => {
                completed = false;
                previous
                    .filter(|old| old.affinity < pet.affinity)
                    .map(|_| format!("{} reached affinity {}.", pet.name, pet.affinity))
            }
        };
        self.roster.store(pet, now);
        self.roster.select_existing();
        if completed {
            self.pending = None;
        }
        if let Some(notice) = notice {
            self.notice = Some((false, notice));
        }
    }

    fn expire_pending(&mut self, now: Duration) {
        if self
            .pending
            .as_ref()
            .is_some_and(|(_, sent)| now.saturating_sub(*sent) >= Duration::from_secs(10))
        {
            self.pending = None;
            self.roster.listed = false;
            self.notice = Some((
                true,
                "No reply received. Refresh the list and check the result before retrying.".into(),
            ));
        }
    }
}

fn reset_ui(
    mut state: ResMut<PetUiState>,
    mut windows: ResMut<UiStateWindows>,
    #[cfg(feature = "rmlui")] mut rml_ui: rml::Inputs,
    #[cfg(feature = "rmlui")] mut egui: EguiContexts,
) {
    state.panel = Panel::default();
    windows.pet_open = false;
    #[cfg(feature = "rmlui")]
    rml_ui.hide(&mut state.rml, &mut egui);
}

// Run in-game even when the panel is closed: updates and appearances are unsolicited.
#[allow(clippy::too_many_arguments)]
pub(super) fn ui_system(
    mut commands: Commands,
    mut events: EventReader<RoseBrowserEvent>,
    mut egui: EguiContexts,
    mut windows: ResMut<UiStateWindows>,
    mut state: ResMut<PetUiState>,
    shared_catalog: Option<Res<PetCatalog>>,
    connection: Option<Res<GameConnection>>,
    entities: Res<ClientEntityList>,
    inventory: Query<&Inventory>,
    mut world_pets: Query<(&WorldPet, &mut ClientEntityName, &mut MoveSpeed)>,
    config: Res<Config>,
    game_data: Res<GameData>,
    time: Res<Time>,
    #[cfg(feature = "rmlui")] mut rml_ui: rml::Inputs,
) {
    let PetUiState {
        catalog,
        panel,
        #[cfg(feature = "rmlui")]
        rml,
    } = &mut *state;
    let catalog = shared_catalog.as_deref().unwrap_or(catalog);
    let connection = connection
        .as_deref()
        .filter(|conn| !conn.client_message_tx.is_closed());
    let session = connection.zip(entities.player_entity);
    let had_session = panel.player.is_some();
    if panel.start_session(session) {
        if had_session {
            windows.pet_open = false;
        }
        #[cfg(feature = "rmlui")]
        rml_ui.hide(rml, &mut egui);
    }

    let now = time.elapsed();
    for event in events.iter() {
        match &event.0 {
            ServerMessage::Pet(PetMessage::Appearance(appearance)) if shared_catalog.is_none() => {
                // Preserve name/speed handling in hosts without the renderer. The
                // renderer requires generation-safe routing via queue_world_message.
                if let Some(entity) = find_actor(&entities, appearance.entity_id) {
                    let appearance = appearance.clone();
                    commands
                        .add(move |world: &mut World| attach_appearance(world, entity, appearance));
                }
            }
            ServerMessage::Pet(message) if session.is_some() => {
                panel.receive(message, now, &game_data.items, catalog.cached());
            }
            _ => {}
        }
    }
    for (pet, mut name, mut speed) in &mut world_pets {
        // The NPC model/ability systems can initialise these after the spawn frame.
        let appearance = &pet.appearance;
        if name.name != appearance.name {
            name.name.clone_from(&appearance.name);
        }
        if appearance.run_speed != 0 && speed.speed != f32::from(appearance.run_speed) {
            speed.speed = f32::from(appearance.run_speed);
        }
    }
    panel.expire_pending(now);

    let Some((connection, player)) = session else {
        windows.pet_open = false;
        #[cfg(feature = "rmlui")]
        rml_ui.hide(rml, &mut egui);
        return;
    };
    panel.set_open(windows.pet_open, connection);
    if !windows.pet_open {
        #[cfg(feature = "rmlui")]
        rml_ui.hide(rml, &mut egui);
        return;
    }

    let view = PanelView {
        inventory: inventory.get(player).ok(),
        game_data: &game_data,
        catalog: catalog.get(&config),
        now,
    };
    #[cfg(feature = "rmlui")]
    if rml_ui.show(rml, &mut egui, &mut windows, panel, &view, connection) {
        panel.set_open(windows.pet_open, connection);
        return;
    }

    egui::Window::new("Pets")
        .id(egui::Id::new("rosebrowser_pets"))
        .frame(rose_style::panel())
        .open(&mut windows.pet_open)
        .default_width(420.0)
        .show(egui.ctx_mut(), |ui| {
            egui::ScrollArea::vertical()
                .max_height(545.0)
                .show(ui, |ui| view.draw(ui, panel, connection));
        });
    panel.set_open(windows.pet_open, connection);
}

struct Source {
    slot: ItemSlot,
    item: Item,
}

impl Source {
    fn still_available(&self, inventory: Option<&Inventory>) -> bool {
        inventory.and_then(|inv| inv.get_item(self.slot)) == Some(&self.item)
    }
}

fn inventory_sources(inventory: &Inventory) -> impl Iterator<Item = (ItemSlot, &Item)> {
    [
        &inventory.equipment,
        &inventory.consumables,
        &inventory.materials,
        &inventory.vehicles,
    ]
    .into_iter()
    .flat_map(|page| {
        page.slots
            .iter()
            .enumerate()
            .filter_map(move |(index, item)| {
                Some((ItemSlot::Inventory(page.page_type, index), item.as_ref()?))
            })
    })
}

struct Target {
    slot: u8,
    kind: u16,
    name: String,
}

impl From<&PetData> for Target {
    fn from(pet: &PetData) -> Self {
        Self {
            slot: pet.slot,
            kind: pet.kind,
            name: pet.name.clone(),
        }
    }
}

impl Target {
    fn label(&self) -> String {
        format!("{} (slot {})", self.name, self.slot + 1)
    }

    fn matches(&self, pet: &PetData) -> bool {
        pet.slot == self.slot && pet.kind == self.kind && pet.name == self.name
    }

    fn validate(&self, roster: &Roster, needs_active: bool) -> Result<(), &'static str> {
        let pet = roster
            .get(self.slot)
            .filter(|pet| self.matches(pet))
            .ok_or("The selected pet changed. Cancel and select it again.")?;
        if needs_active && pet.state != PetState::WithOwner {
            return Err("The selected pet is no longer with you.");
        }
        Ok(())
    }
}

enum Confirmation {
    Hatch(Source, String),
    Rename(Target, Source, String),
    Sale(Target, Source),
    Explore(Target),
}

impl Confirmation {
    fn prompt(&self) -> (&'static str, String) {
        match self {
            Self::Hatch(..) => ("Hatch", "Hatch a pet from one egg?".into()),
            Self::Rename(pet, ..) => ("Rename", format!("Rename {} using one plate?", pet.label())),
            Self::Sale(pet, _) => (
                "Sell",
                format!("Let {} sell the selected item(s)?", pet.label()),
            ),
            Self::Explore(pet) => (
                "Explore",
                format!("Send {} exploring for about 30 minutes?", pet.label()),
            ),
        }
    }

    fn name_mut(&mut self) -> Option<&mut String> {
        match self {
            Self::Hatch(_, name) | Self::Rename(_, _, name) => Some(name),
            _ => None,
        }
    }

    fn source(&self) -> Option<&Source> {
        match self {
            Self::Hatch(source, _) | Self::Rename(_, source, _) | Self::Sale(_, source) => {
                Some(source)
            }
            Self::Explore(_) => None,
        }
    }

    fn prepare(
        &self,
        inventory: Option<&Inventory>,
        roster: &Roster,
    ) -> Result<(PetRequest, ExpectedReply), &'static str> {
        if !roster.listed {
            return Err("The pet list is out of date. Cancel and refresh it.");
        }
        if self
            .source()
            .is_some_and(|source| !source.still_available(inventory))
        {
            return Err(
                "The item or its quantity changed in this slot. Cancel and select it again.",
            );
        }
        Ok(match self {
            Self::Hatch(egg, name) => {
                let slot = roster.free_slot().ok_or("There is no free pet slot.")?;
                let name = checked_name(name)?;
                (
                    PetRequest::Hatch {
                        egg_slot: egg.slot,
                        name: name.clone(),
                    },
                    ExpectedReply::Hatch { slot, name },
                )
            }
            Self::Rename(pet, plate, name) => {
                pet.validate(roster, false)?;
                let name = checked_name(name)?;
                if name == pet.name {
                    return Err("Enter a different name before using a rename plate.");
                }
                (
                    PetRequest::Rename {
                        plate_slot: plate.slot,
                        pet_slot: pet.slot,
                        name: name.clone(),
                    },
                    ExpectedReply::Rename {
                        slot: pet.slot,
                        name,
                    },
                )
            }
            Self::Sale(pet, item) => {
                pet.validate(roster, true)?;
                (
                    PetRequest::Sell {
                        pet_slot: pet.slot,
                        item_slot: item.slot,
                        quantity: item.item.get_quantity(),
                    },
                    ExpectedReply::Sale { slot: pet.slot },
                )
            }
            Self::Explore(pet) => {
                pet.validate(roster, true)?;
                (
                    PetRequest::Explore { pet_slot: pet.slot },
                    ExpectedReply::Explore { slot: pet.slot },
                )
            }
        })
    }
}

fn checked_name(input: &str) -> Result<String, &'static str> {
    let name = input.trim();
    if (2..=16).contains(&name.chars().count())
        && name.len() <= 31
        && name
            .split(' ')
            .all(|word| !word.is_empty() && word.chars().all(char::is_alphanumeric))
    {
        // The server also applies its own word filter to the final request.
        Ok(name.to_owned())
    } else {
        Err("Use 2–16 letters or numbers, with single spaces and at most 31 UTF-8 bytes.")
    }
}

enum Action {
    Send(PetRequest),
    Confirm(Confirmation),
}

enum ConfirmationChoice {
    Send(PetRequest, ExpectedReply),
    Cancel,
}

#[derive(Clone, Copy)]
enum SourceUse {
    Hatch,
    Feed,
    Rename,
    Equip,
    LearnEmotion,
    LearnSkill,
    PouchPut,
    Sell,
}

impl SourceUse {
    fn label(self) -> &'static str {
        match self {
            Self::Hatch => "Hatch an egg…",
            Self::Feed => "Feed…",
            Self::Rename => "Rename…",
            Self::Equip => "Equip…",
            Self::LearnEmotion => "Learn from an emotion book…",
            Self::LearnSkill => "Learn from a skill book…",
            Self::PouchPut => "Put a stack in the pouch…",
            Self::Sell => "Sell through Peddler…",
        }
    }

    fn accepts(self, item: &BaseItemData, catalog: Option<&PetDatabase>) -> bool {
        let class = match self {
            Self::Hatch => ItemClass::PetEgg,
            Self::Feed => ItemClass::PetFood,
            Self::Rename => ItemClass::PetRename,
            Self::LearnEmotion => ItemClass::PetEmotionBook,
            Self::LearnSkill => ItemClass::PetSkillBook,
            Self::Equip => {
                return item.id.item_type == ItemType::Material
                    && matches!(item.class, ItemClass::PetClothes | ItemClass::PetAccessory)
                    && catalog.map_or(true, |db| {
                        db.get_equipment_slot(item.id.item_number).is_some()
                    });
            }
            Self::PouchPut => return item.use_restriction.can_keep_in_bank(),
            Self::Sell => return item.use_restriction.can_sell(),
        };
        item.id.item_type == ItemType::Consumable && item.class == class
    }
}

enum Control {
    Bath,
    Deposit,
    Withdraw,
    Explore,
    Unequip(PetEquipmentSlot, u16),
    PerformEmotion(u16),
    SetSkill(u16, u8),
    PouchTake(u8, Item),
}

const EQUIPMENT_LABELS: [&str; 4] = ["Clothes", "Head", "Back", "Other"];

struct PanelView<'a> {
    inventory: Option<&'a Inventory>,
    game_data: &'a GameData,
    catalog: Option<&'a PetDatabase>,
    now: Duration,
}

impl PanelView<'_> {
    fn species(&self, pet: &PetData) -> String {
        self.catalog
            .and_then(|db| db.get_kind(pet.kind))
            .map_or_else(|| format!("Kind #{}", pet.kind), |kind| kind.name.clone())
    }

    fn pet_state(&self, timed: &TimedPet) -> String {
        let pet = &timed.data;
        match pet.state {
            PetState::WithOwner => "With you".into(),
            PetState::Deposited => "In Sicru's care (Junon Polis)".into(),
            PetState::Exploring => format!(
                "Exploring · {} remaining",
                duration_text(timed.remaining(pet.explore_remaining, self.now))
            ),
        }
    }

    fn food_status(&self, timed: &TimedPet) -> String {
        let food = timed.remaining(timed.data.food_remaining, self.now);
        if food > 0 && timed.data.food_item != 0 {
            format!(
                "{} · {} remaining",
                item_name(
                    &self.game_data.items,
                    ItemReference::new(ItemType::Consumable, usize::from(timed.data.food_item))
                ),
                duration_text(food)
            )
        } else {
            "Hungry".into()
        }
    }

    fn bath_status(&self, timed: &TimedPet) -> String {
        let bath = timed.remaining(timed.data.bath_cooldown, self.now);
        if bath == 0 {
            "Ready".into()
        } else {
            format!("{} remaining", duration_text(bath))
        }
    }

    fn can_explore(&self, pet: &PetData) -> bool {
        self.catalog
            .and_then(|db| {
                let group = db.get_group(db.get_kind(pet.kind)?.group)?;
                Some(
                    group
                        .explore
                        .iter()
                        .any(|entry| entry.affinity == pet.affinity && !entry.loot.is_empty()),
                )
            })
            .unwrap_or(true)
    }

    fn knows(&self, pet: &PetData, kind: PetSkillKind) -> bool {
        pet.skills.iter().any(|state| {
            self.catalog
                .and_then(|db| db.get_skill(state.id))
                .is_some_and(|skill| skill.kind == kind)
        })
    }

    fn control(&self, roster: &Roster, control: &Control) -> Option<Action> {
        if !roster.listed {
            return None;
        }
        let timed = roster.selected()?;
        let pet = &timed.data;
        let pet_slot = pet.slot;
        let active = pet.state == PetState::WithOwner;
        Some(Action::Send(match *control {
            Control::Bath if active && timed.remaining(pet.bath_cooldown, self.now) == 0 => {
                PetRequest::Bath { pet_slot }
            }
            Control::Deposit if active => PetRequest::Deposit { pet_slot },
            Control::Withdraw if pet.state == PetState::Deposited && !roster.has_active_pet() => {
                PetRequest::Withdraw { pet_slot }
            }
            Control::Explore if active && self.can_explore(pet) => {
                return Some(Action::Confirm(Confirmation::Explore(pet.into())));
            }
            Control::Unequip(slot, number)
                if active && number != 0 && pet.equipment[slot.index()] == number =>
            {
                PetRequest::Unequip {
                    pet_slot,
                    equipment_slot: slot.index() as u8,
                }
            }
            Control::PerformEmotion(emotion) if active && pet.emotions.contains(&emotion) => {
                PetRequest::PerformEmotion { pet_slot, emotion }
            }
            Control::SetSkill(skill, current) => {
                let state = pet
                    .skills
                    .iter()
                    .find(|state| state.id == skill && state.setting == current)?;
                let kind = self.catalog?.get_skill(skill)?.kind;
                PetRequest::SetSkill {
                    pet_slot,
                    skill,
                    setting: next_setting(kind, state.setting)?,
                }
            }
            Control::PouchTake(pouch_slot, ref item)
                if active
                    && roster
                        .pouch(pet)
                        .get(usize::from(pouch_slot))
                        .and_then(Option::as_ref)
                        == Some(item) =>
            {
                PetRequest::PouchTake {
                    pet_slot,
                    pouch_slot,
                }
            }
            _ => return None,
        }))
    }

    fn source_allowed(&self, roster: &Roster, purpose: SourceUse) -> bool {
        if !roster.listed {
            return false;
        }
        if matches!(purpose, SourceUse::Hatch) {
            return roster.free_slot().is_some();
        }
        let Some(timed) = roster.selected() else {
            return false;
        };
        if matches!(purpose, SourceUse::Rename) {
            return true;
        }
        let pet = &timed.data;
        pet.state == PetState::WithOwner
            && match purpose {
                SourceUse::Feed => timed.remaining(pet.food_remaining, self.now) == 0,
                SourceUse::Sell => self.knows(pet, PetSkillKind::Peddler),
                SourceUse::PouchPut => {
                    self.knows(pet, PetSkillKind::Pouch) || !roster.pouch(pet).is_empty()
                }
                _ => true,
            }
    }

    fn sources(&self, purpose: SourceUse) -> impl Iterator<Item = (ItemSlot, &Item)> + '_ {
        self.inventory
            .into_iter()
            .flat_map(inventory_sources)
            .filter(move |(_, item)| {
                self.game_data
                    .items
                    .get_base_item(item.get_item_reference())
                    .is_some_and(|item| purpose.accepts(item, self.catalog))
            })
    }

    fn source_action(&self, roster: &Roster, purpose: SourceUse, source: Source) -> Option<Action> {
        if !self.source_allowed(roster, purpose) || !source.still_available(self.inventory) {
            return None;
        }
        let item = self
            .game_data
            .items
            .get_base_item(source.item.get_item_reference())?;
        if !purpose.accepts(item, self.catalog) {
            return None;
        }
        if matches!(purpose, SourceUse::Hatch) {
            return Some(Action::Confirm(Confirmation::Hatch(source, String::new())));
        }
        let pet = &roster.selected()?.data;
        let pet_slot = pet.slot;
        Some(Action::Send(match purpose {
            SourceUse::Feed => PetRequest::Feed {
                pet_slot,
                food_slot: source.slot,
            },
            SourceUse::Equip => PetRequest::Equip {
                pet_slot,
                item_slot: source.slot,
            },
            SourceUse::LearnEmotion => PetRequest::LearnEmotion {
                pet_slot,
                book_slot: source.slot,
            },
            SourceUse::LearnSkill => PetRequest::LearnSkill {
                pet_slot,
                book_slot: source.slot,
            },
            SourceUse::PouchPut => PetRequest::PouchPut {
                pet_slot,
                item_slot: source.slot,
            },
            SourceUse::Rename => {
                return Some(Action::Confirm(Confirmation::Rename(
                    pet.into(),
                    source,
                    pet.name.clone(),
                )))
            }
            SourceUse::Sell => {
                return Some(Action::Confirm(Confirmation::Sale(pet.into(), source)))
            }
            SourceUse::Hatch => return None,
        }))
    }

    fn prepare_confirmation(
        &self,
        confirmation: &Confirmation,
        roster: &Roster,
    ) -> Result<(PetRequest, ExpectedReply), &'static str> {
        let prepared = confirmation.prepare(self.inventory, roster)?;
        let target = match confirmation {
            Confirmation::Hatch(..) => return Ok(prepared),
            Confirmation::Explore(pet)
            | Confirmation::Rename(pet, ..)
            | Confirmation::Sale(pet, _) => pet,
        };
        let pet = roster
            .selected()
            .map(|timed| &timed.data)
            .filter(|pet| target.matches(pet))
            .ok_or("The selected pet changed. Cancel and select it again.")?;
        match confirmation {
            Confirmation::Explore(_) if !self.can_explore(pet) => {
                Err("Raise your pet's affinity first.")
            }
            Confirmation::Sale(..) if !self.knows(pet, PetSkillKind::Peddler) => {
                Err("Your pet does not know that skill.")
            }
            _ => Ok(prepared),
        }
    }

    fn draw(&self, ui: &mut egui::Ui, panel: &mut Panel, connection: &GameConnection) {
        if let Some((error, notice)) = &panel.notice {
            if *error {
                ui.colored_label(ui.visuals().error_fg_color, notice);
            } else {
                ui.label(notice);
            }
        }
        if let Some(confirmation) = &mut panel.confirmation {
            if let Some(choice) = self.confirm(ui, confirmation, &panel.roster) {
                panel.finish_confirmation(choice, connection, self.now);
            }
            return;
        }
        if panel.pending.is_some() {
            ui.label("Waiting for the server to confirm…");
            return;
        }
        if ui.add(rose_style::button("Refresh pets")).clicked() {
            panel.notice = None;
            panel.refresh(connection);
        }
        if !panel.roster.listed {
            ui.label("No pet list received yet.");
            return;
        }
        if self.catalog.is_none() {
            ui.small("Pet catalog unavailable. Some names and skill controls are unavailable.");
        }
        if self.inventory.is_none() {
            ui.small("Waiting for inventory data.");
        }

        let roster = &mut panel.roster;
        ui.horizontal_wrapped(|ui| {
            for pet in roster.slots.iter().flatten() {
                if ui
                    .selectable_label(
                        roster.selected == Some(pet.data.slot),
                        format!("{}. {}", pet.data.slot + 1, pet.data.name),
                    )
                    .clicked()
                {
                    roster.selected = Some(pet.data.slot);
                }
            }
        });
        let mut action = None;
        if let Some(pet) = roster.selected() {
            ui.push_id(pet.data.slot, |ui| {
                self.details(ui, roster, pet, &mut action);
                self.skills(ui, roster, &pet.data, &mut action);
                self.emotions(ui, roster, &pet.data, &mut action);
            });
        } else {
            ui.label("You have no pets.");
        }
        ui.separator();
        if roster.free_slot().is_some() {
            if let Some(hatch) = self.pick_source(ui, roster, SourceUse::Hatch) {
                action = Some(hatch);
            }
        } else {
            ui.small("All pet slots are occupied.");
        }
        if let Some(action) = action {
            panel.apply(action, connection);
        }
    }

    fn confirm(
        &self,
        ui: &mut egui::Ui,
        confirmation: &mut Confirmation,
        roster: &Roster,
    ) -> Option<ConfirmationChoice> {
        let (button, title) = confirmation.prompt();
        ui.heading(title);
        if let Some(name) = confirmation.name_mut() {
            ui.add(
                egui::TextEdit::singleline(name)
                    .hint_text("Pet name")
                    .char_limit(16),
            );
        }
        if let Some(source) = confirmation.source() {
            ui.label(source_label(
                &self.game_data.items,
                source.slot,
                &source.item,
            ))
            .on_hover_ui(|ui| ui_add_item_tooltip(ui, self.game_data, None, &source.item));
        }
        let prepared = self.prepare_confirmation(confirmation, roster);
        if let Err(error) = &prepared {
            ui.small(*error);
        }
        ui.horizontal(|ui| {
            if ui
                .add_enabled(prepared.is_ok(), rose_style::button(button))
                .clicked()
            {
                prepared
                    .ok()
                    .map(|(request, expected)| ConfirmationChoice::Send(request, expected))
            } else if ui.add(rose_style::button("Cancel")).clicked() {
                Some(ConfirmationChoice::Cancel)
            } else {
                None
            }
        })
        .inner
    }

    fn details(
        &self,
        ui: &mut egui::Ui,
        roster: &Roster,
        timed: &TimedPet,
        action: &mut Option<Action>,
    ) {
        let pet = &timed.data;
        let active = pet.state == PetState::WithOwner;
        ui.heading(format!("{} ({})", pet.name, self.species(pet)));
        ui.label(self.pet_state(timed));
        ui.label(format!("Affinity {}", affinity_status(pet)));
        ui.label(format!(
            "Mood {:.1} / 100 · Tension {} / 100",
            f32::from(pet.mood) / 10.0,
            pet.tension
        ));
        ui.label(format!(
            "Leg strength {} · {} explorations · {} m walked",
            pet.leg_strength, pet.explorations, pet.distance
        ));
        ui.label(format!("Food: {}", self.food_status(timed)));
        ui.label(format!("Bath: {}", self.bath_status(timed)));
        match pet.state {
            PetState::WithOwner => {
                control_button(
                    ui,
                    "Leave with Sicru",
                    self.control(roster, &Control::Deposit),
                    action,
                );
                ui.small(care_hint(roster, pet));
                ui.horizontal_wrapped(|ui| {
                    if let Some(feed) = self.pick_source(ui, roster, SourceUse::Feed) {
                        *action = Some(feed);
                    }
                    control_button(ui, "Bathe", self.control(roster, &Control::Bath), action);
                    let explore = self.control(roster, &Control::Explore);
                    if ui
                        .add_enabled(explore.is_some(), rose_style::button("Explore…"))
                        .on_disabled_hover_text("Raise your pet's affinity first.")
                        .clicked()
                    {
                        *action = explore;
                    }
                });
            }
            PetState::Deposited => {
                control_button(
                    ui,
                    "Take back from Sicru",
                    self.control(roster, &Control::Withdraw),
                    action,
                );
                ui.small(care_hint(roster, pet));
            }
            PetState::Exploring => {}
        }
        if let Some(rename) = self.pick_source(ui, roster, SourceUse::Rename) {
            *action = Some(rename);
        }

        ui.collapsing("Equipment", |ui| {
            for (slot, label) in PetEquipmentSlot::ALL.into_iter().zip(EQUIPMENT_LABELS) {
                let index = slot.index();
                let number = pet.equipment[index];
                ui.push_id(index, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(format!(
                            "{label}: {}",
                            equipment_name(&self.game_data.items, number)
                        ));
                        if number != 0 {
                            control_button(
                                ui,
                                "Take off",
                                self.control(roster, &Control::Unequip(slot, number)),
                                action,
                            );
                        }
                    });
                });
            }
            if active {
                if let Some(equip) = self.pick_source(ui, roster, SourceUse::Equip) {
                    *action = Some(equip);
                }
            }
        });
    }

    fn skills(
        &self,
        ui: &mut egui::Ui,
        roster: &Roster,
        pet: &PetData,
        action: &mut Option<Action>,
    ) {
        let active = pet.state == PetState::WithOwner;
        let pouch = roster.pouch(pet);
        ui.collapsing("Skills", |ui| {
            let catalog_skills = self.catalog.into_iter().flat_map(|db| &db.skills);
            for skill in catalog_skills {
                let state = pet.skills.iter().find(|state| state.id == skill.id);
                ui.push_id(skill.id, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(&skill.name).on_hover_text(&skill.description);
                        if let Some(state) = state {
                            if skill.kind.has_setting() {
                                control_button(
                                    ui,
                                    &setting_label(skill.kind, state.setting),
                                    self.control(
                                        roster,
                                        &Control::SetSkill(skill.id, state.setting),
                                    ),
                                    action,
                                );
                            } else {
                                ui.small("Learned");
                            }
                        } else {
                            ui.small(format!(
                                "Not learned · affinity {} required",
                                skill.required_affinity
                            ));
                        }
                    })
                });
            }
            for state in pet
                .skills
                .iter()
                .filter(|state| self.catalog.and_then(|db| db.get_skill(state.id)).is_none())
            {
                ui.label(format!("Skill #{} · setting {}", state.id, state.setting));
            }
            if active {
                if let Some(learn) = self.pick_source(ui, roster, SourceUse::LearnSkill) {
                    *action = Some(learn);
                }
                if self.knows(pet, PetSkillKind::Peddler) {
                    if let Some(sale) = self.pick_source(ui, roster, SourceUse::Sell) {
                        *action = Some(sale);
                    }
                }
            }
        });
        if self.knows(pet, PetSkillKind::Pouch) || !pouch.is_empty() {
            ui.collapsing("Pet pouch", |ui| {
                if pouch.is_empty() {
                    ui.small("No pouch contents received yet.");
                } else {
                    ui.small(format!(
                        "{} / {} slots in use",
                        pouch.iter().flatten().count(),
                        pouch.len()
                    ));
                }
                for (index, item) in pouch
                    .iter()
                    .enumerate()
                    .filter_map(|(i, item)| Some((i, item.as_ref()?)))
                {
                    ui.push_id(index, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(format!(
                                "#{}: {}",
                                index + 1,
                                item_label(&self.game_data.items, item)
                            ));
                            control_button(
                                ui,
                                "Take",
                                self.control(
                                    roster,
                                    &Control::PouchTake(index as u8, item.clone()),
                                ),
                                action,
                            );
                        })
                    });
                }
                if active {
                    if let Some(put) = self.pick_source(ui, roster, SourceUse::PouchPut) {
                        *action = Some(put);
                    }
                }
            });
        }
    }

    fn emotions(
        &self,
        ui: &mut egui::Ui,
        roster: &Roster,
        pet: &PetData,
        action: &mut Option<Action>,
    ) {
        let active = pet.state == PetState::WithOwner;
        ui.collapsing("Emotions", |ui| {
            if pet.emotions.is_empty() {
                ui.label("No learned emotions.");
            }
            for emotion in &pet.emotions {
                let name = self
                    .catalog
                    .and_then(|db| db.get_emotion(*emotion))
                    .map_or_else(|| format!("Emotion #{emotion}"), |data| data.name.clone());
                control_button(
                    ui,
                    &name,
                    self.control(roster, &Control::PerformEmotion(*emotion)),
                    action,
                );
            }
            if active {
                if let Some(learn) = self.pick_source(ui, roster, SourceUse::LearnEmotion) {
                    *action = Some(learn);
                }
            }
        });
    }

    fn pick_source(
        &self,
        ui: &mut egui::Ui,
        roster: &Roster,
        purpose: SourceUse,
    ) -> Option<Action> {
        let label = purpose.label();
        let mut candidates = self.sources(purpose).peekable();
        if !self.source_allowed(roster, purpose) || candidates.peek().is_none() {
            let response = ui.add_enabled(false, rose_style::button(label));
            if candidates.peek().is_none() {
                response.on_disabled_hover_text("No matching item in your regular inventory.");
            }
            return None;
        }
        let mut selected = None;
        egui::ComboBox::from_id_source(label)
            .selected_text(label)
            .show_ui(ui, |ui| {
                for (slot, item) in candidates {
                    if ui
                        .selectable_label(false, source_label(&self.game_data.items, slot, item))
                        .on_hover_ui(|ui| ui_add_item_tooltip(ui, self.game_data, None, item))
                        .clicked()
                    {
                        selected = Some(Source {
                            slot,
                            item: item.clone(),
                        });
                        ui.close_menu();
                    }
                }
            });
        self.source_action(roster, purpose, selected?)
    }
}

fn control_button(
    ui: &mut egui::Ui,
    label: &str,
    prepared: Option<Action>,
    action: &mut Option<Action>,
) {
    if ui
        .add_enabled(prepared.is_some(), rose_style::button(label))
        .clicked()
    {
        *action = prepared;
    }
}

fn care_hint(roster: &Roster, pet: &PetData) -> &'static str {
    match pet.state {
        PetState::WithOwner => "Care is only available near Sicru in Junon Polis.",
        PetState::Deposited if roster.has_active_pet() => {
            "Leave your current pet with Sicru first."
        }
        PetState::Deposited => "You must be near Sicru to take your pet back.",
        PetState::Exploring => "Your pet will return after exploring.",
    }
}

fn affinity_status(pet: &PetData) -> String {
    if pet.affinity_exp_next > 0 {
        format!(
            "{} · {} / {} XP",
            pet.affinity, pet.affinity_exp, pet.affinity_exp_next
        )
    } else {
        pet.affinity.to_string()
    }
}

fn equipment_name(items: &ItemDatabase, number: u16) -> String {
    if number == 0 {
        "Empty".into()
    } else {
        item_name(
            items,
            ItemReference::new(ItemType::Material, usize::from(number)),
        )
    }
}

fn setting_label(kind: PetSkillKind, setting: u8) -> String {
    if setting == 0 {
        "Off".into()
    } else if kind.is_threshold() {
        format!("Below {setting}%")
    } else {
        "On".into()
    }
}

fn next_setting(kind: PetSkillKind, setting: u8) -> Option<u8> {
    if !kind.has_setting() {
        return None;
    }
    if kind.is_threshold() {
        const THRESHOLDS: [u8; 4] = [0, 30, 50, 70];
        Some(
            THRESHOLDS
                .iter()
                .position(|&value| value == setting)
                .map_or(0, |i| THRESHOLDS[(i + 1) % THRESHOLDS.len()]),
        )
    } else {
        Some(u8::from(setting == 0))
    }
}

fn item_name(items: &ItemDatabase, item: ItemReference) -> String {
    items
        .get_base_item(item)
        .filter(|data| !data.name.is_empty())
        .map_or_else(
            || format!("{:?} #{}", item.item_type, item.item_number),
            |data| data.name.to_string(),
        )
}

fn item_label(items: &ItemDatabase, item: &Item) -> String {
    format!(
        "{} ×{}",
        item_name(items, item.get_item_reference()),
        item.get_quantity()
    )
}

fn source_label(items: &ItemDatabase, slot: ItemSlot, item: &Item) -> String {
    if let ItemSlot::Inventory(page, index) = slot {
        let page = match page {
            InventoryPageType::Equipment => "Equipment",
            InventoryPageType::Consumables => "Consumables",
            InventoryPageType::Materials => "Materials",
            InventoryPageType::Vehicles => "Vehicles",
            InventoryPageType::ItemMall => "Item Mall",
        };
        format!("{page} #{} · {}", index + 1, item_label(items, item))
    } else {
        item_label(items, item)
    }
}

fn duration_text(seconds: u32) -> String {
    match seconds {
        3600.. => format!("{} h {} min", seconds / 3600, seconds / 60 % 60),
        60..=3599 => format!("{} min", seconds / 60),
        _ => format!("{seconds} s"),
    }
}

fn error_text(error: PetError) -> &'static str {
    match error {
        PetError::NoFreeSlot => "You cannot own any more pets.",
        PetError::InvalidName => "This name cannot be used.",
        PetError::NoPet => "You have no pet in this slot, or pets are unavailable on this server.",
        PetError::NotWithOwner => "Your pet is not nearby.",
        PetError::WrongPetGroup => "This emotion is not for this pet.",
        PetError::AlreadyLearned => "Your pet already knows it.",
        PetError::TooManyEmotions => "Your pet cannot learn any more.",
        PetError::AffinityTooLow | PetError::CannotExplore => "Raise your pet's affinity first.",
        PetError::MissingPrerequisite => "Your pet has not learned the prerequisite.",
        PetError::ExclusiveEmotion => "This emotion conflicts with one your pet knows.",
        PetError::ConditionsNotMet => "The conditions for this action are not met.",
        PetError::FoodStillActive => "Wait for the current meal to expire.",
        PetError::BathTooSoon => "Give it some time before bathing your pet again.",
        PetError::MoodTooLow => "Restore your pet's mood before leaving it in care.",
        PetError::InvalidItem => "This item cannot be used for that action.",
        PetError::EquipmentUnavailable => "The slot is empty or your inventory has no room.",
        PetError::KeeperTooFar => "Talk to Sicru, the livestock farmer in Junon Polis.",
        PetError::SkillNotLearned => "Your pet does not know that skill.",
        PetError::PouchFull => "Your pet's pouch is full.",
        PetError::CannotSell => "This item cannot be sold.",
        PetError::ActivePetAlreadyOut => "Leave your current pet with Sicru first.",
    }
}

#[cfg(test)]
mod tests {
    use rose_data::StackableItem;
    use rose_game_common::messages::pet::{PetAppearance, PetSkillState};
    use rose_network_common::PacketWriter;
    use rose_network_irose::pet_packets::PacketServerPet;

    use super::*;
    use crate::components::{ClientEntity, ClientEntityType};

    pub(super) fn pet(slot: u8, name: &str, state: PetState) -> PetData {
        PetData {
            slot,
            name: name.into(),
            state,
            kind: 7,
            affinity: 3,
            affinity_exp: 1234,
            affinity_exp_next: 2000,
            mood: 627,
            tension: 64,
            leg_strength: 5,
            messages: 0,
            explorations: 9,
            distance: 90702,
            bath_cooldown: 350,
            food_item: 2635,
            food_remaining: 70008,
            explore_remaining: 1700,
            emotions: vec![2, 15],
            equipment: [1001, 0, 0, 1084],
            skills: vec![PetSkillState { id: 3, setting: 50 }],
        }
    }

    #[test]
    fn requests_use_the_web_wire_slots_and_quantities() {
        let consumable_slot = ItemSlot::Inventory(InventoryPageType::Consumables, 3);
        let item_slot = ItemSlot::Inventory(InventoryPageType::Materials, 11);
        for (request, payload) in [
            (PetRequest::OpenWindow, &b"\x72\x00"[..]),
            (PetRequest::CloseWindow, &b"\x73\x00"[..]),
            (PetRequest::Withdraw { pet_slot: 2 }, &b"\xda\x00\x02"[..]),
            (
                PetRequest::Equip {
                    pet_slot: 2,
                    item_slot,
                },
                &b"\x82\x00\x02\x53\x00"[..],
            ),
            (
                PetRequest::Unequip {
                    pet_slot: 2,
                    equipment_slot: 1,
                },
                &b"\x83\x00\x02\x01"[..],
            ),
            (
                PetRequest::Feed {
                    pet_slot: 2,
                    food_slot: consumable_slot,
                },
                &b"\x7f\x00\x02\x2d\x00"[..],
            ),
            (
                PetRequest::Hatch {
                    egg_slot: consumable_slot,
                    name: "Ronya".into(),
                },
                &b"\x78\x00\x2d\x00Ronya\x00"[..],
            ),
            (
                PetRequest::Sell {
                    pet_slot: 0,
                    item_slot,
                    quantity: 5,
                },
                &b"\xe4\x00\x00\x53\x00\x05\x00\x00\x00"[..],
            ),
            (
                PetRequest::SetSkill {
                    pet_slot: 2,
                    skill: 3,
                    setting: 70,
                },
                &b"\xe1\x00\x02\x03\x00\x46"[..],
            ),
        ] {
            let packet = encode_client(&ClientMessage::Pet(request)).unwrap();
            assert_eq!(packet.command, 0x7f0);
            assert_eq!(packet.data.as_ref(), payload);
        }
        assert!(encode_client(&ClientMessage::JoinZoneRequest).is_none());
    }

    #[test]
    fn decoder_routes_pet_replies_and_propagates_malformed_packets() {
        let message = PetMessage::List {
            pets: vec![pet(2, "Tse", PetState::Exploring)],
        };
        let packet = Packet::from(&PacketServerPet { message: &message });
        let decoded = decode_server(&packet).unwrap().unwrap();
        assert!(is_message(&decoded));
        let ServerMessage::Pet(PetMessage::List { pets }) = decoded else {
            panic!("expected a pet list")
        };
        assert_eq!(pets.len(), 1);
        assert_eq!(pets[0].slot, 2);
        assert_eq!(pets[0].name, "Tse");
        assert_eq!(pets[0].state, PetState::Exploring);
        assert_eq!(pets[0].equipment, [1001, 0, 0, 1084]);
        assert_eq!(pets[0].skills, [PetSkillState { id: 3, setting: 50 }]);
        assert!(decode_server(&PacketWriter::new(0x7f1).into()).is_err());
        assert!(decode_server(&PacketWriter::new(0x70d).into())
            .unwrap()
            .is_none());
        assert!(!is_message(&ServerMessage::ConnectionRequestSuccess {
            packet_sequence_id: 0
        }));
    }

    #[test]
    fn window_only_sends_on_transitions_and_waits_for_a_fresh_list() {
        let (client_message_tx, mut outgoing) = tokio::sync::mpsc::unbounded_channel();
        let (_incoming, server_message_rx) = crossbeam_channel::unbounded();
        let connection = GameConnection {
            client_message_tx,
            server_message_rx,
        };
        let mut panel = Panel::default();
        panel.roster.replace(&[], Duration::ZERO);
        panel.set_open(true, &connection);
        panel.set_open(true, &connection);
        assert!(!panel.roster.listed);
        assert!(matches!(
            outgoing.try_recv().unwrap(),
            ClientMessage::Pet(PetRequest::OpenWindow)
        ));
        assert!(outgoing.try_recv().is_err());

        panel.set_open(false, &connection);
        panel.set_open(false, &connection);
        assert!(matches!(
            outgoing.try_recv().unwrap(),
            ClientMessage::Pet(PetRequest::CloseWindow)
        ));
        assert!(outgoing.try_recv().is_err());
    }

    #[test]
    fn pet_ui_rejects_a_replacement_connection_even_for_the_same_player() {
        let connection = || {
            let (client_message_tx, outgoing) = tokio::sync::mpsc::unbounded_channel();
            let (_incoming, server_message_rx) = crossbeam_channel::unbounded();
            (
                GameConnection {
                    client_message_tx,
                    server_message_rx,
                },
                outgoing,
            )
        };
        let (first, _first_outgoing) = connection();
        let (second, _second_outgoing) = connection();
        let player = Entity::from_raw(1);
        let mut panel = Panel::default();
        assert!(panel.start_session(Some((&first, player))));
        assert!(!panel.start_session(Some((&first, player))));
        panel.open = true;
        panel
            .roster
            .replace(&[pet(0, "Ronya", PetState::WithOwner)], Duration::ZERO);
        panel.confirmation = Some(Confirmation::Explore(panel.roster.get(0).unwrap().into()));
        assert!(panel.start_session(Some((&second, player))));
        assert!(!panel.open && !panel.roster.listed && panel.confirmation.is_none());
        assert!(panel.roster.selected().is_none());
        assert!(panel.start_session(None));
        assert!(panel.player.is_none());
    }

    #[test]
    fn list_replaces_slots_and_countdown_never_changes_server_state() {
        let mut roster = Roster::default();
        let now = Duration::from_secs(8);
        let exploring = pet(3, "Tse", PetState::Exploring);
        roster.replace(
            &[pet(1, "Ronya", PetState::WithOwner), exploring.clone()],
            now,
        );
        assert_eq!(roster.selected, Some(1));
        roster.selected = Some(3);
        roster.pouches[1].push(None);
        roster.replace(&[exploring, pet(255, "Invalid", PetState::WithOwner)], now);
        assert_eq!(roster.selected, Some(3));
        assert!(roster.get(1).is_none());
        assert!(roster.pouches[1].is_empty());
        assert!(!roster.has_active_pet());
        let timed = roster.slots[3].as_ref().unwrap();
        assert_eq!(timed.remaining(20, now + Duration::from_millis(5999)), 15);
        assert_eq!(timed.remaining(20, now + Duration::from_secs(5000)), 0);
        assert_eq!(timed.data.state, PetState::Exploring);
    }

    #[test]
    fn hatch_waits_for_the_matching_new_server_pet() {
        let mut panel = Panel::default();
        panel
            .roster
            .replace(&[pet(0, "First", PetState::WithOwner)], Duration::ZERO);
        panel.pending = Some((
            ExpectedReply::Hatch {
                slot: 1,
                name: "New pet".into(),
            },
            Duration::ZERO,
        ));
        panel.update(&pet(2, "Another pet", PetState::Deposited), Duration::ZERO);
        assert!(panel.pending.is_some());
        assert_eq!(panel.roster.selected, Some(0));
        panel.update(&pet(1, "New pet", PetState::Deposited), Duration::ZERO);
        assert!(panel.pending.is_none());
        assert_eq!(panel.roster.selected, Some(1));
        assert_eq!(panel.roster.get(1).unwrap().state, PetState::Deposited);
        assert_eq!(
            panel.notice.unwrap().1,
            "New pet hatched and is in Sicru's care."
        );
    }

    #[test]
    fn sale_confirmation_uses_the_exact_inventory_stack() {
        let mut inventory = Inventory::default();
        let material = ItemReference::new(ItemType::Material, 42);
        let item = Item::from(StackableItem::new(material, 5).unwrap());
        inventory.materials.slots[1] = Some(item.clone());
        inventory.materials.slots[11] = Some(item.clone());
        inventory.item_mall.slots[11] = Some(item.clone());
        let slot = ItemSlot::Inventory(InventoryPageType::Materials, 11);
        let slots: Vec<_> = inventory_sources(&inventory)
            .map(|(slot, _)| slot)
            .collect();
        assert_eq!(
            slots,
            [ItemSlot::Inventory(InventoryPageType::Materials, 1), slot]
        );

        let mut roster = Roster::default();
        let pet = pet(2, "Peddler", PetState::WithOwner);
        roster.replace(&[pet.clone()], Duration::ZERO);
        let confirmation = Confirmation::Sale((&pet).into(), Source { slot, item });
        assert!(
            matches!(confirmation.prepare(Some(&inventory), &roster).unwrap().0,
            PetRequest::Sell { pet_slot: 2, item_slot, quantity: 5 } if item_slot == slot)
        );
        inventory.materials.slots[11] = Some(StackableItem::new(material, 4).unwrap().into());
        assert!(confirmation.prepare(Some(&inventory), &roster).is_err());
        inventory.materials.slots[11] = None;
        assert!(confirmation.prepare(Some(&inventory), &roster).is_err());
    }

    #[test]
    fn hatch_requires_inventory_and_a_free_authoritative_slot() {
        let mut inventory = Inventory::default();
        let egg = Item::from(
            StackableItem::new(ItemReference::new(ItemType::Consumable, 2620), 2).unwrap(),
        );
        inventory.consumables.slots[3] = Some(egg.clone());
        let slot = ItemSlot::Inventory(InventoryPageType::Consumables, 3);
        let confirmation = Confirmation::Hatch(Source { slot, item: egg }, "Étoile 7".into());
        let mut roster = Roster::default();
        assert!(confirmation.prepare(Some(&inventory), &roster).is_err());
        roster.replace(&[], Duration::ZERO);
        assert!(
            matches!(confirmation.prepare(Some(&inventory), &roster).unwrap().0,
            PetRequest::Hatch { egg_slot, name } if egg_slot == slot && name == "Étoile 7")
        );
        assert!(confirmation.prepare(None, &roster).is_err());
        let full: Vec<_> = (0..PET_SLOT_COUNT)
            .map(|i| pet(i as u8, "Ronya", PetState::Deposited))
            .collect();
        roster.replace(&full, Duration::ZERO);
        assert!(confirmation.prepare(Some(&inventory), &roster).is_err());
        assert!(checked_name("Two  spaces").is_err());
        assert!(checked_name("Name\0").is_err());
        assert!(checked_name(&"猫".repeat(11)).is_err());
    }

    #[test]
    fn rename_requires_a_different_name_and_the_same_pet() {
        let mut inventory = Inventory::default();
        let plate = Item::from(
            StackableItem::new(ItemReference::new(ItemType::Consumable, 2634), 1).unwrap(),
        );
        inventory.consumables.slots[2] = Some(plate.clone());
        let slot = ItemSlot::Inventory(InventoryPageType::Consumables, 2);
        let mut roster = Roster::default();
        let selected = pet(3, "Ronya", PetState::Deposited);
        roster.replace(std::slice::from_ref(&selected), Duration::ZERO);
        let draft = |name: &str| {
            Confirmation::Rename(
                (&selected).into(),
                Source {
                    slot,
                    item: plate.clone(),
                },
                name.into(),
            )
        };
        assert!(draft("Ronya").prepare(Some(&inventory), &roster).is_err());
        assert!(
            matches!(draft("Toma").prepare(Some(&inventory), &roster).unwrap().0,
            PetRequest::Rename { plate_slot, pet_slot: 3, name } if plate_slot == slot && name == "Toma")
        );
        roster.store(&pet(3, "Unnamed", PetState::Deposited), Duration::ZERO);
        assert!(draft("Toma").prepare(Some(&inventory), &roster).is_err());
    }

    #[test]
    fn settings_follow_web_cycles_but_passives_have_no_toggle() {
        assert_eq!(
            [0, 30, 50, 70].map(|old| next_setting(PetSkillKind::HealthPotion, old)),
            [Some(30), Some(50), Some(70), Some(0)]
        );
        assert_eq!(next_setting(PetSkillKind::LootMoney, 0), Some(1));
        assert_eq!(next_setting(PetSkillKind::LootMoney, 1), Some(0));
        assert_eq!(next_setting(PetSkillKind::Pouch, 0), None);
        assert_eq!(next_setting(PetSkillKind::Peddler, 1), None);
    }

    #[test]
    fn appearance_decorates_the_existing_server_monster_only() {
        let mut world = World::new();
        let id = ClientEntityId(42);
        let monster = world
            .spawn(ClientEntity::new(id, ClientEntityType::Monster))
            .id();
        let player = world
            .spawn(ClientEntity::new(id, ClientEntityType::Character))
            .id();
        let appearance = PetAppearance {
            entity_id: id,
            owner_entity_id: Some(ClientEntityId(7)),
            kind: 16,
            name: "Toma".into(),
            equipment: [1007, 1004, 0, 0],
            run_speed: 642,
        };
        attach_appearance(&mut world, player, appearance.clone());
        assert!(world.get::<WorldPet>(player).is_none());
        attach_appearance(&mut world, monster, appearance);
        let registered = &world.get::<WorldPet>(monster).unwrap().appearance;
        assert_eq!(registered.name, "Toma");
        assert_eq!(registered.run_speed, 642);
        assert_eq!(world.entities().len(), 2);
    }
}
