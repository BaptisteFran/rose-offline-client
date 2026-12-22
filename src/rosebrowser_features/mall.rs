use std::{
    borrow::Cow,
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    future::Future,
    time::Instant,
};

use bevy::prelude::{EventReader, Local, Res, ResMut};
use bevy_egui::{egui, EguiContexts};
use rose_data::{Item, ItemClass, ItemDatabase, ItemType, VehiclePartIndex};
use rose_game_common::messages::{
    client::ClientMessage,
    server::{MallCatalogEntry, MallTransactionError, ServerMessage},
};
use rose_network_common::Packet;
use rose_network_irose::{
    game_client_packets::{
        PacketClientMallBuyRequest, PacketClientMallCollectRequest,
        PacketClientMallDonationTokenRequest, PacketClientMallListRequest,
    },
    game_server_packets::{
        PacketServerMallBuyResult, PacketServerMallCollectResult, PacketServerMallDonationToken,
        PacketServerMallList, PacketServerMallTransactionError, ServerPackets,
    },
};
use tokio::sync::mpsc::{UnboundedSender, WeakUnboundedSender};

use super::{
    character_preview::{preview_gesture, CharacterPreviewEvent, PreviewRequests, PreviewSource},
    RoseBrowserEvent,
};
use crate::{
    resources::{GameConnection, GameData},
    ui::{
        rose_style::{button, panel},
        UiStateWindows,
    },
    Config,
};

#[cfg(feature = "rmlui")]
use crate::{resources::UiResources, rmlui::RmlUiPort};

mod checkout;
#[cfg(feature = "rmlui")]
mod rml;
use checkout::{Action as CheckoutAction, Checkout, Endpoint as CheckoutEndpoint};

pub(super) fn encode_client(message: &ClientMessage) -> Option<Packet> {
    Some(match *message {
        ClientMessage::MallListRequest => (&PacketClientMallListRequest).into(),
        ClientMessage::MallBuyRequest { catalog_id } => {
            (&PacketClientMallBuyRequest { catalog_id }).into()
        }
        ClientMessage::MallCollectRequest { slot_index } if u16::try_from(slot_index).is_ok() => {
            (&PacketClientMallCollectRequest { slot_index }).into()
        }
        ClientMessage::MallDonationTokenRequest => (&PacketClientMallDonationTokenRequest).into(),
        _ => return None,
    })
}

type CatalogParts = Option<Vec<MallCatalogEntry>>;

tokio::task_local! {
    static CATALOG_PARTS: RefCell<CatalogParts>;
}

/// The parent must wrap each game connection future in its own scope, not the
/// network thread or an individual packet handler. Packets have no stream ID.
pub(super) async fn scope_connection<F: Future>(connection: F) -> F::Output {
    CATALOG_PARTS.scope(RefCell::default(), connection).await
}

fn assemble(parts: &mut CatalogParts, part: PacketServerMallList) -> Option<ServerMessage> {
    if part.first {
        *parts = Some(part.catalog);
    } else {
        parts.as_mut()?.extend(part.catalog);
    }
    if part.last {
        Some(ServerMessage::MallList {
            catalog: parts.take()?,
            mall_points: part.mall_points,
            storage: part.storage,
        })
    } else {
        None
    }
}

fn decode_list(packet: &Packet) -> anyhow::Result<Option<ServerMessage>> {
    if let Ok(result) = CATALOG_PARTS.try_with(|parts| {
        let mut parts = parts.borrow_mut();
        match PacketServerMallList::try_from(packet) {
            Ok(part) => Ok(assemble(&mut parts, part)),
            Err(error) => {
                *parts = None;
                Err(error.into())
            }
        }
    }) {
        return result;
    }
    let part = PacketServerMallList::try_from(packet)?;
    anyhow::ensure!(
        part.first && part.last,
        "multipart mall list received outside its game connection scope"
    );
    Ok(assemble(&mut None, part))
}

/// A `MallList` packet is consumed even when it returns `None`: only the final
/// fragment publishes a message.
pub(super) fn decode_server(packet: &Packet) -> anyhow::Result<Option<ServerMessage>> {
    Ok(Some(match packet.command {
        command if command == ServerPackets::MallList as u16 => return decode_list(packet),
        command if command == ServerPackets::MallBuyResult as u16 => {
            let PacketServerMallBuyResult {
                slot_index,
                item,
                mall_points,
            } = PacketServerMallBuyResult::try_from(packet)?;
            ServerMessage::MallBuyResult {
                slot_index,
                item,
                mall_points,
            }
        }
        command if command == ServerPackets::MallCollectResult as u16 => {
            let result = PacketServerMallCollectResult::try_from(packet)?;
            ServerMessage::MallCollectResult {
                slot_index: result.slot_index,
            }
        }
        command if command == ServerPackets::MallTransactionError as u16 => {
            let result = PacketServerMallTransactionError::try_from(packet)?;
            ServerMessage::MallTransactionError {
                error: result.error,
            }
        }
        command if command == ServerPackets::MallDonationToken as u16 => {
            let reply = PacketServerMallDonationToken::try_from(packet)?;
            ServerMessage::MallDonationToken { token: reply.token }
        }
        _ => return Ok(None),
    }))
}

pub(super) fn is_message(message: &ServerMessage) -> bool {
    matches!(
        message,
        ServerMessage::MallList { .. }
            | ServerMessage::MallBuyResult { .. }
            | ServerMessage::MallCollectResult { .. }
            | ServerMessage::MallTransactionError { .. }
            | ServerMessage::MallDonationToken { .. }
    )
}

struct Offer {
    entry: MallCatalogEntry,
    search_name: String,
    subcategory: &'static str,
}

struct Snapshot {
    points: i64,
    storage: BTreeMap<usize, Item>,
    offers: Vec<Offer>,
    categories: Vec<String>,
    recommended: Vec<usize>,
    alphabetical: Vec<usize>,
}

impl Snapshot {
    fn new(
        catalog: &[MallCatalogEntry],
        points: i64,
        storage: &[(usize, Item)],
        items: Option<&ItemDatabase>,
    ) -> Self {
        const CATEGORY_ORDER: [&str; 5] = ["Items", "Equipment", "Weapons", "Travel", "Specials"];
        let mut categories = Vec::new();
        let offers: Vec<_> = catalog
            .iter()
            .map(|entry| {
                if !categories.contains(&entry.category) {
                    categories.push(entry.category.clone());
                }
                Offer {
                    entry: entry.clone(),
                    search_name: entry.display_name.to_lowercase(),
                    subcategory: subcategory(&entry.item, items),
                }
            })
            .collect();
        categories.sort_by_key(|name| {
            CATEGORY_ORDER
                .iter()
                .position(|category| *category == name)
                .unwrap_or(CATEGORY_ORDER.len())
        });
        let mut recommended: Vec<_> = (0..offers.len()).collect();
        let mut alphabetical = recommended.clone();
        recommended.sort_by_key(|&index| !offers[index].entry.is_new);
        alphabetical.sort_by(|&a, &b| offers[a].search_name.cmp(&offers[b].search_name));
        Self {
            points,
            storage: storage.iter().cloned().collect(),
            offers,
            categories,
            recommended,
            alphabetical,
        }
    }

    fn has_featured(&self) -> bool {
        self.recommended
            .first()
            .is_some_and(|&index| self.offers[index].entry.is_new)
    }

    fn offer(&self, id: i32) -> Option<&MallCatalogEntry> {
        self.offers
            .iter()
            .find(|offer| offer.entry.catalog_id == id)
            .map(|offer| &offer.entry)
    }
}

fn subcategory(item: &Item, items: Option<&ItemDatabase>) -> &'static str {
    use ItemClass::*;

    let reference = item.get_item_reference();
    let class = items
        .and_then(|items| items.get_base_item(reference))
        .map_or(Unknown, |item| item.class);
    match (reference.item_type, class) {
        (ItemType::Head, HairAccessory) => "Hair Accessories",
        (ItemType::Head, _) => "Hats",
        (ItemType::Face, FaceMask) => "Masks",
        (ItemType::Face, FaceGlasses) => "Glasses",
        (ItemType::Face, _) => "Face Accessories",
        (ItemType::Body, _) => "Outfits",
        (ItemType::Hands, _) => "Gloves",
        (ItemType::Feet, _) => "Shoes",
        (ItemType::Back, Wings) => "Wings",
        (ItemType::Back, BackArmor) => "Capes",
        (ItemType::Back, _) => "Bags",
        (ItemType::Jewellery, _) => "Jewelry",
        (ItemType::Weapon, OneHandedSword | OneHandedBlunt) => "One-Handed",
        (ItemType::Weapon, TwoHandedSword | Spear | TwoHandedAxe) => "Two-Handed",
        (ItemType::Weapon, Bow | Crossbow) => "Bows & Crossbows",
        (ItemType::Weapon, Gun | Launcher | DualGuns) => "Guns & Launchers",
        (ItemType::Weapon, MagicStaff | MagicWand) => "Staffs & Wands",
        (ItemType::Weapon, Katar | DualSwords) => "Katars & Dual Swords",
        (ItemType::Weapon, _) => "Other Weapons",
        (ItemType::SubWeapon, _) => "Shields",
        (ItemType::Vehicle, _) => match items
            .and_then(|items| items.get_vehicle_item(reference.item_number))
            .map(|item| item.vehicle_part)
        {
            Some(VehiclePartIndex::Body) => "Vehicle Bodies",
            Some(VehiclePartIndex::Engine) => "Vehicle Engines",
            Some(VehiclePartIndex::Leg) => "Vehicle Wheels",
            _ => "Vehicle Accessories",
        },
        (_, Mount) => "Mounts",
        (_, PetSkillBook) => "Pet Skill Books",
        (_, PetEmotionBook) => "Pet Emotion Books",
        (_, PetEgg | PetFood | PetClothes | PetAccessory | PetRename) => "Pet Items",
        (_, BlankScroll | BuffScroll) => "Scrolls",
        (_, ItemBox) => "Boxes",
        (ItemType::Consumable, Medicine | Food | AutomaticConsumption) => "Potions & Food",
        (ItemType::Consumable, SkillBook) => "Skill Books",
        (ItemType::Consumable, _) => "Consumables",
        (ItemType::Gem, _) => "Gems",
        (ItemType::Material, _) => "Materials",
        _ => "Other",
    }
}

#[derive(Default, PartialEq, Eq, Clone)]
enum Category {
    #[default]
    All,
    Featured,
    Server(String),
}

impl Category {
    fn label(&self) -> &str {
        match self {
            Self::All => "All Items",
            Self::Featured => "Featured",
            Self::Server(name) => name,
        }
    }

    fn matches(&self, entry: &MallCatalogEntry) -> bool {
        match self {
            Self::All => true,
            Self::Featured => entry.is_new,
            Self::Server(name) => entry.category == *name,
        }
    }
}

#[derive(Default)]
struct Browser {
    purchases: bool,
    search: String,
    category: Category,
    subcategory: Option<&'static str>,
    alphabetical: bool,
    selected: Option<i32>,
}

#[derive(Clone, Copy)]
enum Pending {
    List,
    Buy,
    Collect(usize),
}

impl Pending {
    fn status(self) -> &'static str {
        match self {
            Self::List => "Loading the catalog…",
            Self::Buy => "Waiting for purchase confirmation from the server…",
            Self::Collect(_) => "Waiting for the server to move the item…",
        }
    }
}

#[cfg_attr(feature = "rmlui", derive(Clone, PartialEq, Eq))]
enum Action {
    Refresh,
    AskBuy(i32),
    ConfirmBuy(i32),
    CancelBuy(i32),
    Collect(usize),
    TryOn(Item),
    Checkout(CheckoutAction),
}

type Requests = UnboundedSender<ClientMessage>;

#[derive(Default)]
pub(super) struct MallUiState {
    session: Option<WeakUnboundedSender<ClientMessage>>,
    was_open: bool,
    refresh_on_idle: bool,
    snapshot: Option<Snapshot>,
    pending: Option<Pending>,
    confirmation: Option<i32>,
    notice: Option<&'static str>,
    browser: Browser,
    checkout: Checkout,
    #[cfg(feature = "rmlui")]
    rml: rml::State,
}

impl MallUiState {
    fn set_connection(&mut self, requests: Option<&Requests>) -> bool {
        let same = match (&self.session, requests) {
            (None, None) => true,
            (Some(old), Some(new)) => old.upgrade().is_some_and(|old| old.same_channel(new)),
            _ => false,
        };
        if !same {
            *self = Self {
                session: requests.map(Requests::downgrade),
                ..Self::default()
            };
        }
        !same
    }

    fn open_window(&mut self, requests: Option<&Requests>) {
        if !self.was_open && !matches!(self.pending, Some(Pending::List)) {
            self.refresh_on_idle = true;
        }
        self.was_open = true;
        if let Some(requests) = requests {
            if self.refresh_on_idle && self.pending.is_none() && !self.checkout.is_waiting() {
                self.refresh(requests);
            }
        }
    }

    fn close_window(&mut self) -> bool {
        self.confirmation = None;
        self.checkout.cancel();
        #[cfg(feature = "rmlui")]
        self.rml.forget_input();
        std::mem::take(&mut self.was_open)
    }

    fn send(&mut self, requests: &Requests, message: ClientMessage, pending: Pending) {
        match requests.send(message) {
            Ok(()) => self.pending = Some(pending),
            Err(_) => self.notice = Some("The game connection is unavailable."),
        }
    }

    fn refresh(&mut self, requests: &Requests) {
        self.confirmation = None;
        self.refresh_on_idle = false;
        self.send(requests, ClientMessage::MallListRequest, Pending::List);
    }

    fn buyable(&self, catalog_id: i32) -> bool {
        self.snapshot.as_ref().is_some_and(|snapshot| {
            snapshot.offer(catalog_id).is_some_and(|offer| {
                offer.price_points > 0 && offer.price_points <= snapshot.points
            })
        })
    }

    fn idle(&self) -> bool {
        self.pending.is_none() && !self.refresh_on_idle && !self.checkout.is_waiting()
    }

    fn act(&mut self, requests: &Requests, action: Action) {
        if !self.idle() {
            return;
        }
        match action {
            Action::Refresh => {
                self.notice = None;
                self.refresh(requests);
            }
            Action::AskBuy(catalog_id)
                if self.confirmation.is_none() && self.buyable(catalog_id) =>
            {
                self.notice = None;
                self.confirmation = Some(catalog_id);
            }
            Action::ConfirmBuy(catalog_id) if self.confirmation == Some(catalog_id) => {
                // Refresh cancels confirmation, so this still refers to the displayed snapshot.
                self.confirmation = None;
                if self.buyable(catalog_id) {
                    self.send(
                        requests,
                        ClientMessage::MallBuyRequest { catalog_id },
                        Pending::Buy,
                    );
                }
            }
            Action::CancelBuy(catalog_id) if self.confirmation == Some(catalog_id) => {
                self.confirmation = None;
            }
            Action::Collect(slot_index)
                if self.confirmation.is_none()
                    && self
                        .snapshot
                        .as_ref()
                        .is_some_and(|s| s.storage.contains_key(&slot_index)) =>
            {
                self.notice = None;
                self.send(
                    requests,
                    ClientMessage::MallCollectRequest { slot_index },
                    Pending::Collect(slot_index),
                );
            }
            _ => {}
        }
    }

    fn act_checkout(
        &mut self,
        requests: &Requests,
        action: CheckoutAction,
        endpoint: Option<&CheckoutEndpoint>,
        now: Instant,
        launch: impl FnOnce(&str) -> bool,
    ) {
        let endpoint = endpoint
            .filter(|_| self.idle() && self.confirmation.is_none() && !requests.is_closed());
        match (action, endpoint) {
            (CheckoutAction::Request, Some(endpoint)) => {
                self.notice = self.checkout.request(requests, endpoint, now);
            }
            (CheckoutAction::Open, Some(endpoint)) => {
                if let Some(notice) = self.checkout.open(endpoint, now, launch) {
                    self.notice = Some(notice);
                }
            }
            (CheckoutAction::Cancel, _) => self.checkout.cancel(),
            _ => {}
        }
    }

    fn receive(&mut self, message: &ServerMessage, items: Option<&ItemDatabase>) {
        if let ServerMessage::MallDonationToken { token } = message {
            #[cfg(feature = "rmlui")]
            self.rml.invalidate_model();
            if let Some(notice) = self.checkout.receive(token.as_deref(), Instant::now()) {
                self.notice = Some(notice);
            }
            return;
        }
        match (self.pending, message) {
            (
                Some(Pending::List),
                ServerMessage::MallList {
                    catalog,
                    mall_points,
                    storage,
                },
            ) => {
                if self.snapshot.is_none() && catalog.iter().any(|entry| entry.is_new) {
                    self.browser.category = Category::Featured;
                }
                self.snapshot = Some(Snapshot::new(catalog, *mall_points, storage, items));
            }
            (
                Some(Pending::Buy),
                ServerMessage::MallBuyResult {
                    slot_index,
                    item,
                    mall_points,
                },
            ) => {
                if let Some(snapshot) = &mut self.snapshot {
                    snapshot.points = *mall_points;
                    snapshot.storage.insert(*slot_index, item.clone());
                }
                self.notice = Some("Purchase confirmed. The item is waiting in Purchases.");
            }
            (Some(Pending::Collect(expected)), ServerMessage::MallCollectResult { slot_index })
                if expected == *slot_index =>
            {
                // The normal UpdateInventory handler owns the destination inventory slot.
                if let Some(snapshot) = &mut self.snapshot {
                    snapshot.storage.remove(slot_index);
                }
                self.notice = Some("Item collected into your inventory.");
            }
            (
                Some(Pending::Buy | Pending::Collect(_)),
                ServerMessage::MallTransactionError { error },
            ) => {
                self.notice = Some(match error {
                    MallTransactionError::CatalogItemNotFound => {
                        "That item is no longer available."
                    }
                    MallTransactionError::NotEnoughPoints => "Not enough mall points.",
                    MallTransactionError::ItemMallStorageFull => {
                        "Item Mall storage is full. Collect items first."
                    }
                    MallTransactionError::StorageSlotEmpty => "That item was already collected.",
                    MallTransactionError::InventoryFull => {
                        "Your inventory is full. Free up some space first."
                    }
                });
                self.refresh_on_idle = true;
            }
            _ => return,
        }
        self.pending = None;
        #[cfg(feature = "rmlui")]
        self.rml.invalidate_model();
    }

    fn show(
        &mut self,
        ui: &mut egui::Ui,
        items: Option<&ItemDatabase>,
        preview: &PreviewRequests,
        connected: bool,
        checkout_endpoint: Result<&CheckoutEndpoint, &'static str>,
    ) -> Option<Action> {
        let idle = connected && self.idle();
        let checkout_idle = idle && self.confirmation.is_none();
        let toolbar = ui
            .horizontal(|ui| {
                match self.snapshot.as_ref() {
                    Some(snapshot) => ui.strong(format!("{} points", snapshot.points)),
                    None => ui.strong("Mall points: —"),
                };
                let refresh = ui.add_enabled(idle, button("Refresh")).clicked();
                let checkout = self
                    .checkout
                    .show_request(ui, checkout_endpoint, checkout_idle);
                refresh
                    .then_some(Action::Refresh)
                    .or(checkout.map(Action::Checkout))
            })
            .inner;
        if let Some(notice) = self.notice {
            ui.label(notice);
        }
        if !connected {
            ui.label("No game connection.");
            return None;
        }
        if let Some(pending) = self.pending {
            ui.weak(pending.status());
        }
        let toolbar = self
            .checkout
            .show_progress(ui, checkout_idle)
            .map(Action::Checkout)
            .or(toolbar);
        let Some(snapshot) = &self.snapshot else {
            return toolbar;
        };
        if let Some(entry) = self.confirmation.and_then(|id| snapshot.offer(id)) {
            ui.separator();
            ui.label(format!(
                "Buy {} for {} points?",
                entry.display_name, entry.price_points
            ));
            ui.weak("The server applies the current catalog price.");
            let action = ui
                .horizontal(|ui| {
                    if ui.add_enabled(idle, button("Confirm purchase")).clicked() {
                        Some(Action::ConfirmBuy(entry.catalog_id))
                    } else if ui.add(button("Cancel")).clicked() {
                        Some(Action::CancelBuy(entry.catalog_id))
                    } else {
                        None
                    }
                })
                .inner;
            return toolbar.or(action);
        }

        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.browser.purchases, false, "Catalog");
            ui.selectable_value(
                &mut self.browser.purchases,
                true,
                format!("Purchases ({})", snapshot.storage.len()),
            );
            ui.add(
                egui::TextEdit::singleline(&mut self.browser.search)
                    .hint_text("Search items…")
                    .char_limit(40),
            );
        });
        let search = self.browser.search.to_lowercase();
        let terms: Vec<_> = search.split_whitespace().collect();
        let action = if self.browser.purchases {
            show_storage(ui, snapshot, &terms, items, preview, idle)
        } else {
            self.browser
                .show_catalog(ui, snapshot, &terms, items, preview, idle)
        };
        toolbar.or(action)
    }
}

impl Browser {
    fn normalize_category(&mut self, snapshot: &Snapshot) {
        if match &self.category {
            Category::All => false,
            Category::Featured => !snapshot.has_featured(),
            Category::Server(name) => !snapshot.categories.contains(name),
        } {
            self.category = Category::All;
        }
    }

    fn subcategories(&mut self, snapshot: &Snapshot) -> BTreeSet<&'static str> {
        let subs = if self.category == Category::All {
            BTreeSet::new()
        } else {
            snapshot
                .offers
                .iter()
                .filter(|offer| self.category.matches(&offer.entry))
                .map(|offer| offer.subcategory)
                .collect()
        };
        self.subcategory = self
            .subcategory
            .filter(|sub| subs.len() > 1 && subs.contains(sub));
        subs
    }

    fn catalog_rows<'a: 'b, 'b>(
        &'b self,
        snapshot: &'a Snapshot,
        terms: &'b [&'b str],
    ) -> impl Iterator<Item = &'a Offer> + 'b {
        let order = if self.alphabetical {
            &snapshot.alphabetical
        } else {
            &snapshot.recommended
        };
        order
            .iter()
            .map(move |&index| &snapshot.offers[index])
            .filter(move |offer| {
                self.category.matches(&offer.entry)
                    && self
                        .subcategory
                        .map_or(true, |sub| sub == offer.subcategory)
                    && terms.iter().all(|term| offer.search_name.contains(term))
            })
    }

    fn show_catalog(
        &mut self,
        ui: &mut egui::Ui,
        snapshot: &Snapshot,
        terms: &[&str],
        items: Option<&ItemDatabase>,
        preview: &PreviewRequests,
        idle: bool,
    ) -> Option<Action> {
        self.normalize_category(snapshot);
        ui.horizontal(|ui| {
            let previous = self.category.clone();
            egui::ComboBox::from_id_source("mall_category")
                .selected_text(self.category.label())
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.category, Category::All, "All Items");
                    if snapshot.has_featured() {
                        ui.selectable_value(&mut self.category, Category::Featured, "Featured");
                    }
                    for name in &snapshot.categories {
                        ui.selectable_value(
                            &mut self.category,
                            Category::Server(name.clone()),
                            name,
                        );
                    }
                });
            if self.category != previous {
                self.subcategory = None;
            }
            let subs = self.subcategories(snapshot);
            if subs.len() > 1 {
                egui::ComboBox::from_id_source("mall_subcategory")
                    .selected_text(self.subcategory.unwrap_or("All types"))
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.subcategory, None, "All types");
                        for sub in subs {
                            ui.selectable_value(&mut self.subcategory, Some(sub), sub);
                        }
                    });
            }
            ui.selectable_value(&mut self.alphabetical, false, "Recommended");
            ui.selectable_value(&mut self.alphabetical, true, "A–Z");
        });
        let rows: Vec<_> = self.catalog_rows(snapshot, terms).collect();
        ui.weak(format!("{} items", rows.len()));
        let selected_index = rows
            .iter()
            .position(|offer| self.selected == Some(offer.entry.catalog_id));
        let mut selected = selected_index.unwrap_or(0);
        let mut try_on = None;
        let row_height = ui.spacing().interact_size.y;
        egui::ScrollArea::vertical()
            .id_source("mall_catalog")
            .max_height(240.0)
            .show_rows(ui, row_height, rows.len(), |ui, range| {
                for index in range {
                    let entry = &rows[index].entry;
                    let badge = if entry.is_new { "  ·  NEW" } else { "" };
                    let row = ui.selectable_label(
                        index == selected,
                        format!(
                            "{}  ·  {} pts{badge}",
                            entry.display_name, entry.price_points
                        ),
                    );
                    if row.clicked() {
                        selected = index;
                    } else if preview_gesture(&row) {
                        selected = index;
                        try_on = Some(Action::TryOn(entry.item.clone()));
                    }
                }
            });
        let Some(offer) = rows.get(selected) else {
            self.selected = None;
            ui.label("No catalog items match this view.");
            return None;
        };
        let entry = &offer.entry;
        ui.separator();
        ui.strong(&entry.display_name);
        ui.weak(format!("{} / {}", entry.category, offer.subcategory));
        if let Some(data) =
            items.and_then(|items| items.get_base_item(entry.item.get_item_reference()))
        {
            if !data.description.is_empty() {
                ui.label(&data.description);
            }
        }
        let price = entry.price_points;
        ui.label(offer_price_text(price, snapshot.points));
        let buttons = ui
            .horizontal(|ui| {
                let buy = price > 0
                    && price <= snapshot.points
                    && ui.add_enabled(idle, button("Buy…")).clicked();
                try_on_button(ui, &entry.item, items, preview)
                    .or_else(|| buy.then_some(Action::AskBuy(entry.catalog_id)))
            })
            .inner;
        self.selected = Some(entry.catalog_id);
        try_on.or(buttons)
    }
}

fn offer_price_text(price: i64, points: i64) -> String {
    if price <= 0 {
        "This offer is unavailable.".into()
    } else if price > points {
        let missing = i128::from(price) - i128::from(points);
        format!("{price} points · {missing} more needed")
    } else {
        format!("{price} points · {} left at this price", points - price)
    }
}

fn purchase_name<'a>(item: &Item, items: Option<&'a ItemDatabase>) -> Cow<'a, str> {
    let reference = item.get_item_reference();
    items
        .and_then(|items| items.get_base_item(reference))
        .map(|data| data.name.as_str())
        .filter(|name| !name.is_empty())
        .map(Cow::Borrowed)
        .unwrap_or_else(|| format!("{:?} #{}", reference.item_type, reference.item_number).into())
}

fn try_on_button(
    ui: &mut egui::Ui,
    item: &Item,
    items: Option<&ItemDatabase>,
    preview: &PreviewRequests,
) -> Option<Action> {
    ui.add_enabled(
        items.is_some_and(|items| preview.can_preview(item, items)),
        button("Try on"),
    )
    .on_disabled_hover_text("This item does not show on your character")
    .clicked()
    .then(|| Action::TryOn(item.clone()))
}

fn show_storage(
    ui: &mut egui::Ui,
    snapshot: &Snapshot,
    terms: &[&str],
    items: Option<&ItemDatabase>,
    preview: &PreviewRequests,
    idle: bool,
) -> Option<Action> {
    if snapshot.storage.is_empty() {
        ui.label("Nothing to collect. Purchased items wait here until you collect them.");
        return None;
    }
    let mut action = None;
    let mut found = false;
    egui::ScrollArea::vertical()
        .id_source("mall_purchases")
        .max_height(280.0)
        .show(ui, |ui| {
            for (&slot_index, item) in &snapshot.storage {
                let name = purchase_name(item, items);
                let search_name = name.to_lowercase();
                if !terms.iter().all(|term| search_name.contains(term)) {
                    continue;
                }
                found = true;
                ui.push_id(slot_index, |ui| {
                    ui.horizontal(|ui| {
                        let item_label = ui.label(format!("{name} ×{}", item.get_quantity()));
                        if preview_gesture(&item_label) {
                            action = Some(Action::TryOn(item.clone()));
                        }
                        if ui.add_enabled(idle, button("Collect")).clicked() {
                            action = Some(Action::Collect(slot_index));
                        }
                        if let Some(try_on) = try_on_button(ui, item, items, preview) {
                            action = Some(try_on);
                        }
                    });
                });
            }
        });
    if !found {
        ui.label("No purchase matches your search.");
    }
    action
}

pub(super) fn ui_system(
    mut egui: EguiContexts,
    mut state: Local<MallUiState>,
    mut windows: ResMut<UiStateWindows>,
    mut events: EventReader<RoseBrowserEvent>,
    mut preview: PreviewRequests,
    connection: Option<Res<GameConnection>>,
    game_data: Option<Res<GameData>>,
    config: Res<Config>,
    #[cfg(feature = "rmlui")] mut rml_port: Option<ResMut<RmlUiPort>>,
    #[cfg(feature = "rmlui")] ui_resources: Option<Res<UiResources>>,
) {
    let requests = connection
        .as_ref()
        .map(|conn| &conn.client_message_tx)
        .filter(|tx| !tx.is_closed());
    let was_open = state.was_open;
    let connection_changed = state.set_connection(requests);
    if connection_changed {
        // Queued events have no connection identity; none are replies to the new session's UI.
        events.clear();
        if was_open {
            preview.send(CharacterPreviewEvent::MallClosed);
        }
    }
    let checkout_endpoint = if windows.item_mall_open {
        let endpoint = CheckoutEndpoint::configured(config.server.mall_donation_url.as_deref());
        if let Some(notice) = state
            .checkout
            .update(endpoint.as_ref().ok(), Instant::now())
        {
            state.notice = Some(notice);
        }
        Some(endpoint)
    } else {
        if state.close_window() {
            preview.send(CharacterPreviewEvent::MallClosed);
        }
        #[cfg(feature = "rmlui")]
        {
            if let Some(port) = rml_port.as_deref_mut() {
                rml::hide(&mut port.item_mall);
            }
            if was_open {
                rml::blur_search(egui.ctx_mut());
            }
        }
        None
    };
    let items = game_data.as_ref().map(|data| data.items.as_ref());
    for RoseBrowserEvent(message) in events.iter() {
        state.receive(message, items);
    }
    let Some(checkout_endpoint) = checkout_endpoint else {
        return;
    };
    let checkout_endpoint = checkout_endpoint.as_ref().map_err(|&reason| reason);
    state.open_window(requests);
    let ctx = egui.ctx_mut();
    let mut action = None;
    #[cfg(feature = "rmlui")]
    let used_rml = if let Some(port) = rml_port.as_deref_mut().filter(|port| port.item_mall.ready) {
        let blocked = connection_changed
            || port.native_pointer_blocked()
            || port.message_box.visible
            || windows.menu_open
            || windows.settings_open
            || windows.exit_open
            || windows.create_clan_open
            || windows.party_options_open;
        action = rml::present(
            ctx,
            &mut port.item_mall,
            &mut state,
            &mut windows.item_mall_open,
            blocked,
            rml::Inputs {
                items,
                ui: ui_resources.as_deref(),
                preview: &preview,
                connected: requests.is_some(),
                checkout_endpoint,
            },
        );
        true
    } else {
        if let Some(port) = rml_port.as_deref_mut() {
            rml::hide(&mut port.item_mall);
        }
        state.rml.forget_input();
        rml::blur_search(ctx);
        false
    };
    #[cfg(not(feature = "rmlui"))]
    let used_rml = false;
    if !used_rml {
        egui::Window::new("Item Mall")
            .id(egui::Id::new("rosebrowser_item_mall"))
            .frame(panel())
            .default_width(530.0)
            .open(&mut windows.item_mall_open)
            .show(ctx, |ui| {
                action = state.show(ui, items, &preview, requests.is_some(), checkout_endpoint);
            });
    }
    if !windows.item_mall_open {
        if state.close_window() {
            preview.send(CharacterPreviewEvent::MallClosed);
        }
    } else if let Some(action) = action {
        match action {
            Action::TryOn(item) => {
                preview.send(CharacterPreviewEvent::TryOn(item, PreviewSource::Mall));
            }
            Action::Checkout(action) => {
                if let Some(requests) = requests {
                    state.act_checkout(
                        requests,
                        action,
                        checkout_endpoint.ok(),
                        Instant::now(),
                        checkout::launch_browser,
                    );
                }
            }
            action => {
                if let Some(requests) = requests {
                    state.act(requests, action);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use rose_data::{ItemReference, StackableItem};
    use rose_network_common::PacketWriter;

    use super::*;

    fn item(quantity: u32) -> Item {
        Item::Stackable(
            StackableItem::new(ItemReference::new(ItemType::Consumable, 10), quantity).unwrap(),
        )
    }

    fn entry(catalog_id: i32) -> MallCatalogEntry {
        MallCatalogEntry {
            catalog_id,
            display_name: format!("Offer {catalog_id}"),
            category: "Items".into(),
            item: item(1),
            price_points: 9_007_199_254_740_993,
            is_new: catalog_id == 7,
        }
    }

    fn part(first: bool, last: bool, id: i32) -> Packet {
        (&PacketServerMallList {
            first,
            last,
            catalog: vec![entry(id)],
            mall_points: -3,
            storage: if last { vec![(3, item(2))] } else { vec![] },
        })
            .into()
    }

    fn assert_catalog(
        message: Option<ServerMessage>,
        ids: &[i32],
        points: i64,
        storage_slot: usize,
    ) {
        assert!(message.as_ref().is_some_and(is_message));
        let Some(ServerMessage::MallList {
            catalog,
            mall_points,
            storage,
        }) = message
        else {
            panic!("expected a complete mall snapshot");
        };
        assert_eq!(
            catalog
                .iter()
                .map(|entry| entry.catalog_id)
                .collect::<Vec<_>>(),
            ids
        );
        assert_eq!(catalog[0].price_points, entry(0).price_points);
        assert_eq!(mall_points, points);
        assert_eq!(storage.len(), 1);
        assert_eq!(storage[0].0, storage_slot);
        assert_eq!(storage[0].1.get_quantity(), 2);
    }

    #[test]
    fn local_codecs_own_only_mall_requests_and_replies() -> anyhow::Result<()> {
        let list = encode_client(&ClientMessage::MallListRequest).unwrap();
        assert_eq!(list.command, 0x710);
        assert!(list.data.is_empty());
        PacketClientMallListRequest::try_from(&list)?;
        let buy = encode_client(&ClientMessage::MallBuyRequest {
            catalog_id: 0x1234_5678,
        })
        .unwrap();
        assert_eq!(buy.command, 0x712);
        assert_eq!(
            PacketClientMallBuyRequest::try_from(&buy)?.catalog_id,
            0x1234_5678
        );
        let collect =
            encode_client(&ClientMessage::MallCollectRequest { slot_index: 256 }).unwrap();
        assert_eq!(collect.command, 0x711);
        assert_eq!(
            PacketClientMallCollectRequest::try_from(&collect)?.slot_index,
            256
        );
        assert!(encode_client(&ClientMessage::MallCollectRequest { slot_index: 65_536 }).is_none());
        let donation = encode_client(&ClientMessage::MallDonationTokenRequest).unwrap();
        assert_eq!(donation.command, 0x713);
        assert!(donation.data.is_empty());
        PacketClientMallDonationTokenRequest::try_from(&donation)?;
        assert!(encode_client(&ClientMessage::SitToggle).is_none());

        assert_catalog(decode_server(&part(true, true, 7))?, &[7], -3, 3);
        let buy: Packet = (&PacketServerMallBuyResult {
            slot_index: 5,
            item: item(2),
            mall_points: 42,
        })
            .into();
        assert_eq!(buy.command, 0x712);
        assert!(
            matches!(decode_server(&buy)?, Some(ServerMessage::MallBuyResult { slot_index: 5, item, mall_points: 42 }) if item.get_quantity() == 2)
        );
        let collect: Packet = (&PacketServerMallCollectResult { slot_index: 5 }).into();
        assert_eq!(collect.command, 0x722);
        assert!(matches!(
            decode_server(&collect)?,
            Some(ServerMessage::MallCollectResult { slot_index: 5 })
        ));
        let error = (&PacketServerMallTransactionError {
            error: MallTransactionError::InventoryFull,
        })
            .into();
        assert!(matches!(
            decode_server(&error)?,
            Some(ServerMessage::MallTransactionError {
                error: MallTransactionError::InventoryFull
            })
        ));
        for expected in [None, Some("server-fixture.+")] {
            let reply: Packet = (&PacketServerMallDonationToken {
                token: expected.map(str::to_owned),
            })
                .into();
            assert_eq!(reply.command, 0x714);
            let message = decode_server(&reply)?.unwrap();
            assert!(is_message(&message));
            assert!(matches!(message, ServerMessage::MallDonationToken { token }
                if token.as_deref() == expected));
        }
        assert!(decode_server(&PacketWriter::new(0x712).into()).is_err());
        assert!(decode_server(&PacketWriter::new(0x714).into()).is_err());
        for opcode in [0x718, 0x71a] {
            assert!(decode_server(&PacketWriter::new(opcode).into())?.is_none());
        }
        assert!(!is_message(&ServerMessage::UpdateInventory {
            items: vec![],
            money: None
        }));
        Ok(())
    }

    #[tokio::test]
    async fn assembles_real_split_without_publishing_partial_catalogs() -> anyhow::Result<()> {
        scope_connection(async {
            let ids: Vec<_> = (1..=90).collect();
            let mut parts = PacketServerMallList::split(
                ids.iter().copied().map(entry).collect(),
                500,
                vec![(7, item(2))],
            );
            assert!(parts.len() >= 3);
            let mut last = parts.pop().unwrap();
            for part in &parts {
                assert!(decode_server(&part.into())?.is_none());
            }
            last.mall_points = 501;
            let last = (&last).into();
            assert_catalog(decode_server(&last)?, &ids, 501, 7);
            assert!(decode_server(&last)?.is_none());
            Ok(())
        })
        .await
    }

    #[test]
    fn accepts_an_empty_catalog_with_existing_purchases() -> anyhow::Result<()> {
        let packet = (&PacketServerMallList {
            first: true,
            last: true,
            catalog: vec![],
            mall_points: 10,
            storage: vec![(3, item(1))],
        })
            .into();
        assert!(matches!(
            decode_server(&packet)?,
            Some(ServerMessage::MallList { catalog, mall_points: 10, storage })
                if catalog.is_empty() && storage.len() == 1 && storage[0].0 == 3
        ));
        Ok(())
    }

    #[tokio::test]
    async fn fragments_are_connection_scoped_and_reset_on_first_or_error() -> anyhow::Result<()> {
        assert!(decode_server(&part(true, false, 1)).is_err());
        let (a, b) = tokio::join!(
            scope_connection(async {
                assert!(decode_server(&part(true, false, 1))?.is_none());
                tokio::task::yield_now().await;
                assert_catalog(decode_server(&part(false, true, 2))?, &[1, 2], -3, 3);
                anyhow::Ok(())
            }),
            scope_connection(async {
                assert!(decode_server(&part(false, true, 99))?.is_none());
                assert!(decode_server(&part(true, false, 3))?.is_none());
                tokio::task::yield_now().await;
                assert!(decode_server(&part(true, false, 4))?.is_none());
                assert_catalog(decode_server(&part(false, true, 5))?, &[4, 5], -3, 3);
                assert!(decode_server(&part(true, false, 6))?.is_none());
                assert!(decode_server(&PacketWriter::new(0x710).into()).is_err());
                assert!(decode_server(&part(false, true, 7))?.is_none());
                // Leave an unfinished list behind as if disconnected.
                assert!(decode_server(&part(true, false, 8))?.is_none());
                anyhow::Ok(())
            }),
        );
        a?;
        b?;
        assert!(
            scope_connection(async { decode_server(&part(false, true, 9)) })
                .await?
                .is_none()
        );
        Ok(())
    }

    #[test]
    fn ui_sends_only_confirmed_purchases_and_waits_for_server_state() {
        let (requests, mut outgoing) = tokio::sync::mpsc::unbounded_channel();
        let mut state = MallUiState::default();
        assert!(state.set_connection(Some(&requests)));
        assert!(!state.set_connection(Some(&requests.clone())));
        state.refresh(&requests);
        assert!(matches!(
            outgoing.try_recv().unwrap(),
            ClientMessage::MallListRequest
        ));
        let mut offer = entry(7);
        offer.price_points = 30;
        let mut costly_offer = entry(8);
        costly_offer.price_points = 101;
        state.receive(
            &ServerMessage::MallList {
                catalog: vec![offer, costly_offer],
                mall_points: 100,
                storage: vec![(3, item(1))],
            },
            None,
        );

        state.act(&requests, Action::AskBuy(8));
        state.act(&requests, Action::ConfirmBuy(8));
        state.act(&requests, Action::AskBuy(7));
        state.act(&requests, Action::CancelBuy(7));
        state.act(&requests, Action::ConfirmBuy(7));
        assert!(outgoing.try_recv().is_err());
        state.act(&requests, Action::AskBuy(7));
        state.act(&requests, Action::ConfirmBuy(8));
        state.act(&requests, Action::CancelBuy(8));
        assert!(outgoing.try_recv().is_err());
        state.act(&requests, Action::ConfirmBuy(7));
        state.act(&requests, Action::ConfirmBuy(7));
        assert!(matches!(
            outgoing.try_recv().unwrap(),
            ClientMessage::MallBuyRequest { catalog_id: 7 }
        ));
        assert!(outgoing.try_recv().is_err());
        assert_eq!(state.snapshot.as_ref().unwrap().points, 100);
        assert!(!state.snapshot.as_ref().unwrap().storage.contains_key(&9));
        state.receive(
            &ServerMessage::MallBuyResult {
                slot_index: 9,
                item: item(2),
                mall_points: 69,
            },
            None,
        );
        assert_eq!(state.snapshot.as_ref().unwrap().points, 69);
        assert_eq!(
            state.snapshot.as_ref().unwrap().storage[&9].get_quantity(),
            2
        );

        state.act(&requests, Action::Collect(9));
        assert!(matches!(
            outgoing.try_recv().unwrap(),
            ClientMessage::MallCollectRequest { slot_index: 9 }
        ));
        state.receive(&ServerMessage::MallCollectResult { slot_index: 3 }, None);
        assert!(state.snapshot.as_ref().unwrap().storage.contains_key(&9));
        state.receive(&ServerMessage::MallCollectResult { slot_index: 9 }, None);
        assert!(!state.snapshot.as_ref().unwrap().storage.contains_key(&9));
        assert!(state.snapshot.as_ref().unwrap().storage.contains_key(&3));
        state.act(&requests, Action::Collect(3));
        state.receive(
            &ServerMessage::MallTransactionError {
                error: MallTransactionError::InventoryFull,
            },
            None,
        );
        assert!(state.snapshot.as_ref().unwrap().storage.contains_key(&3));
        assert!(state.refresh_on_idle);

        let (other, _outgoing) = tokio::sync::mpsc::unbounded_channel();
        assert!(state.set_connection(Some(&other)));
        assert!(state.snapshot.is_none());
        assert!(state.pending.is_none());
    }

    #[test]
    fn reopening_drains_an_in_flight_purchase_before_refreshing() {
        let (requests, mut outgoing) = tokio::sync::mpsc::unbounded_channel();
        let mut state = MallUiState::default();
        state.set_connection(Some(&requests));
        state.open_window(Some(&requests));
        assert!(matches!(
            outgoing.try_recv(),
            Ok(ClientMessage::MallListRequest)
        ));
        let mut offer = entry(7);
        offer.price_points = 30;
        let mut other = entry(8);
        other.price_points = 20;
        state.receive(
            &ServerMessage::MallList {
                catalog: vec![offer, other],
                mall_points: 100,
                storage: vec![],
            },
            None,
        );

        state.act(&requests, Action::AskBuy(7));
        assert!(state.close_window());
        state.open_window(Some(&requests));
        assert!(matches!(
            outgoing.try_recv(),
            Ok(ClientMessage::MallListRequest)
        ));
        // Refresh canceled the old confirmation, even before the replacement catalog arrives.
        state.act(&requests, Action::ConfirmBuy(7));
        assert!(outgoing.try_recv().is_err());
        let mut offer = entry(7);
        offer.price_points = 30;
        state.receive(
            &ServerMessage::MallList {
                catalog: vec![offer],
                mall_points: 100,
                storage: vec![],
            },
            None,
        );

        state.act(&requests, Action::AskBuy(7));
        state.act(&requests, Action::ConfirmBuy(7));
        assert!(matches!(
            outgoing.try_recv(),
            Ok(ClientMessage::MallBuyRequest { catalog_id: 7 })
        ));
        assert!(state.close_window());
        state.open_window(Some(&requests));
        state.act(&requests, Action::Refresh);
        state.act(&requests, Action::AskBuy(7));
        state.act(&requests, Action::ConfirmBuy(7));
        assert!(matches!(state.pending, Some(Pending::Buy)));
        assert!(state.confirmation.is_none());
        assert!(outgoing.try_recv().is_err());

        state.receive(
            &ServerMessage::MallBuyResult {
                slot_index: 3,
                item: item(1),
                mall_points: 70,
            },
            None,
        );
        assert!(state.snapshot.as_ref().unwrap().storage.contains_key(&3));
        state.open_window(Some(&requests));
        assert!(matches!(
            outgoing.try_recv(),
            Ok(ClientMessage::MallListRequest)
        ));
        state.open_window(Some(&requests));
        assert!(outgoing.try_recv().is_err());
    }
}
