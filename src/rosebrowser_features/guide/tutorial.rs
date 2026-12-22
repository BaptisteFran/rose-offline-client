use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

use bevy::{
    ecs::system::SystemParam,
    math::Vec3Swizzles,
    prelude::{
        in_state, App, Entity, EventReader, EventWriter, IntoSystemConfigs, OnExit, Query, Res,
        ResMut, Resource, Update, Window, With, Without,
    },
    window::PrimaryWindow,
};
use bevy_egui::{egui, EguiContexts};

use rose_game_common::{
    components::{HealthPoints, Team},
    messages::{client::ClientMessage, server::ServerMessage, ClientEntityId},
};
use tokio::sync::mpsc::WeakUnboundedSender;

use crate::{
    components::{ClientEntity, ClientEntityType, Dead, PlayerCharacter},
    events::{ConversationDialogEvent, LoadZoneEvent, NpcStoreEvent, PersonalStoreEvent},
    resources::{
        AppState, ClientEntityList, GameConnection, SelectedTarget, ServerConfiguration, ServerList,
    },
    systems::rosebrowser_controls::RoseBrowserInput,
    ui::{
        rose_style::{button, panel},
        ui_message_box_system, ui_number_input_dialog_system, UiStateDragAndDrop, UiStateWindows,
    },
    Config, UiSystemSets,
};

use super::{
    catalog::{lessons, Condition, Panel, Signal},
    observations::{
        blocking_windows, desktop_goal_note, open_action, Player, Samples, TutorialUiState,
        WindowChanges,
    },
    progress::{Active, Model, Status},
    storage, RoseBrowserEvent,
};
use crate::rosebrowser_features::character_preview::{CharacterPreviewEvent, PreviewState};

#[cfg(feature = "rmlui")]
use crate::rmlui::RmlUiPort;

#[cfg(feature = "rmlui")]
mod rml;

#[derive(Default)]
struct CatalogState {
    search: String,
    #[cfg(feature = "rmlui")]
    read_web_lesson: bool,
}

#[derive(Clone, Copy)]
enum GuideCard {
    Offer(usize),
    Step(Active),
}

#[derive(Default, Resource)]
pub(super) struct Tutorials {
    session: Option<Session>,
    catalog: Option<CatalogState>,
    catalog_requested: bool,
    #[cfg(feature = "rmlui")]
    rendered_card: Option<GuideCard>,
}

impl Tutorials {
    pub fn request_catalog(&mut self) {
        self.catalog_requested = true;
    }
}

struct Session {
    connection: WeakUnboundedSender<ClientMessage>,
    player: Entity,
    file: Option<PathBuf>,
    storage_error: bool,
    model: Model,
    samples: Samples,
    windows: WindowChanges,
    awaiting_npc_shop: Option<Instant>,
    awaiting_player_shop: Option<(Entity, Instant)>,
    was_dead: bool,
}

impl Session {
    fn new(connection: &GameConnection, player: Entity, file: Option<PathBuf>) -> Self {
        let saved = file
            .as_deref()
            .map(storage::load)
            .transpose()
            .unwrap_or_else(|error| {
                log::warn!("Could not load Fairy Tutorials progress: {error:#}");
                None
            });
        Self {
            connection: connection.client_message_tx.downgrade(),
            player,
            file,
            storage_error: false,
            model: Model::new(lessons(), saved.unwrap_or_default()),
            samples: Samples::default(),
            windows: WindowChanges::default(),
            awaiting_npc_shop: None,
            awaiting_player_shop: None,
            was_dead: false,
        }
    }

    fn belongs_to(&self, player: Entity, connection: &GameConnection) -> bool {
        self.player == player
            && self
                .connection
                .upgrade()
                .is_some_and(|sender| sender.same_channel(&connection.client_message_tx))
    }

    fn set_suggestions(&mut self, enabled: bool) {
        self.model.set_suggestions(enabled);
        self.save();
    }

    fn save(&mut self) {
        if let Some(path) = self.file.as_deref() {
            match storage::save(path, &self.model.saved) {
                Ok(()) => self.storage_error = false,
                Err(error) => {
                    if !self.storage_error {
                        log::warn!("Could not save Fairy Tutorials progress: {error:#}");
                    }
                    self.storage_error = true;
                }
            }
        }
    }
}

pub(super) fn install(app: &mut App) {
    app.init_resource::<Tutorials>()
        .init_resource::<TutorialUiState>()
        .add_systems(OnExit(AppState::Game), reset)
        .add_systems(
            Update,
            tutorial_ui
                .after(ui_message_box_system)
                .after(ui_number_input_dialog_system)
                .in_set(UiSystemSets::UiLast)
                .run_if(in_state(AppState::Game)),
        );
}

fn reset(mut tutorials: ResMut<Tutorials>, mut observations: ResMut<TutorialUiState>) {
    *tutorials = Tutorials::default();
    *observations = TutorialUiState::default();
}

#[derive(SystemParam)]
struct Feeds<'w, 's> {
    server: EventReader<'w, 's, RoseBrowserEvent>,
    load_zone: EventReader<'w, 's, LoadZoneEvent>,
    conversations: EventReader<'w, 's, ConversationDialogEvent>,
    npc_shops: EventReader<'w, 's, NpcStoreEvent>,
    player_shops: EventReader<'w, 's, PersonalStoreEvent>,
}

impl Feeds<'_, '_> {
    fn clear(&mut self) {
        self.server.clear();
        self.load_zone.clear();
        self.conversations.clear();
        self.npc_shops.clear();
        self.player_shops.clear();
    }
}

#[derive(SystemParam)]
struct Game<'w, 's> {
    connection: Option<Res<'w, GameConnection>>,
    target: Option<Res<'w, SelectedTarget>>,
    controls: Option<Res<'w, RoseBrowserInput>>,
    dnd: Option<Res<'w, UiStateDragAndDrop>>,
    server: Option<Res<'w, ServerConfiguration>>,
    server_list: Option<Res<'w, ServerList>>,
    entities: Option<Res<'w, ClientEntityList>>,
    observed_ui: Res<'w, TutorialUiState>,
    preview: Option<Res<'w, PreviewState>>,
    player: Query<'w, 's, Player<'static>, With<PlayerCharacter>>,
    monsters: Query<
        'w,
        's,
        (
            &'static ClientEntity,
            &'static Team,
            Option<&'static HealthPoints>,
        ),
        Without<Dead>,
    >,
}

fn tutorial_ui(
    mut tutorials: ResMut<Tutorials>,
    mut windows: ResMut<UiStateWindows>,
    mut egui: EguiContexts,
    primary_window: Query<(Entity, &Window), With<PrimaryWindow>>,
    config: Res<Config>,
    game: Game,
    mut feeds: Feeds,
    mut preview_requests: EventWriter<CharacterPreviewEvent>,
    #[cfg(feature = "rmlui")] mut port: Option<ResMut<RmlUiPort>>,
) {
    #[cfg(feature = "rmlui")]
    let mut rml = port
        .as_deref_mut()
        .filter(|port| port.arua_guide.ready && port.arua_catalog.ready);
    #[cfg(feature = "rmlui")]
    let was_catalog_visible = rml.as_deref_mut().is_some_and(|port| {
        port.arua_guide.visible = false;
        std::mem::take(&mut port.arua_catalog.visible)
    });
    let (ctx, focused) = primary_window
        .get_single()
        .ok()
        .map_or((None, false), |(entity, window)| {
            (egui.try_ctx_for_window_mut(entity), window.focused)
        });

    let Some((connection, player)) = game
        .connection
        .as_deref()
        .filter(|connection| !connection.client_message_tx.is_closed())
        .zip(game.player.get_single().ok())
    else {
        *tutorials = Tutorials::default();
        feeds.clear();
        #[cfg(feature = "rmlui")]
        if let Some(ctx) = ctx {
            rml::blur_search(ctx);
        }
        return;
    };
    let Tutorials {
        session,
        catalog,
        catalog_requested,
        #[cfg(feature = "rmlui")]
        rendered_card,
    } = &mut *tutorials;
    #[cfg(feature = "rmlui")]
    let previous_card = rendered_card.take();
    let same_session = session
        .as_ref()
        .is_some_and(|session| session.belongs_to(player.entity, connection));
    if !same_session {
        if session.is_some() {
            *catalog = None;
            feeds.clear();
        }
        *session = Some(Session::new(
            connection,
            player.entity,
            storage::path(
                &config,
                game.server.as_deref(),
                game.server_list.as_deref(),
                player.character,
            ),
        ));
    }
    let Some(session) = session.as_mut() else {
        return;
    };
    let now = Instant::now();
    // Native removes ClientEntity while waiting to rejoin after a teleport.
    let mut loading = false;
    for event in feeds.load_zone.iter() {
        loading |= event.despawn_other_zones;
    }
    let player_id = player
        .client_entity
        .filter(|_| !loading)
        .map(|player| player.id);
    let joined = player_id.is_some();
    if !joined {
        session.awaiting_npc_shop = None;
        session.awaiting_player_shop = None;
    }
    let npc_dialog = ctx
        .as_deref()
        .is_some_and(|ctx| temp_flag(ctx, "rose_npc_conversation_open"));
    let new_npc_dialog = matches!(
        feeds.conversations.iter().last(),
        Some(ConversationDialogEvent::OpenNpcDialog(..))
    );
    if joined && npc_dialog && new_npc_dialog {
        session.model.observe(Signal::Open(Panel::NpcChat));
    }
    if joined && player.dead.is_some() && !session.was_dead {
        session.model.observe(Signal::Open(Panel::Revive));
    }
    session.was_dead = joined && player.dead.is_some();
    if joined
        && player.quests.is_some()
        && game.observed_ui.tracked_quest_for == Some(player.entity)
    {
        session
            .model
            .observe(Signal::State(Condition::QuestTracked));
    }
    let preview_open = game
        .preview
        .as_deref()
        .is_some_and(|preview| preview.open_for(player.entity));
    session
        .windows
        .sample(&windows, preview_open, &mut session.model, joined);
    observe_replies(
        session,
        &mut feeds,
        game.entities.as_deref(),
        &windows,
        now,
        player_id,
    );

    let zone = if joined && focused && player.dead.is_none() && player.health.hp > 0 {
        game.entities
            .as_deref()
            .and_then(|entities| entities.zone_id)
    } else {
        None
    };
    let hostile_monster = |entity| {
        game.monsters.get(entity).is_ok_and(|(client, team, hp)| {
            client.entity_type == ClientEntityType::Monster
                && hp.is_none_or(|hp| hp.hp > 0)
                && player
                    .team
                    .is_some_and(|own| team.id != own.id && team.id != Team::DEFAULT_NPC_TEAM_ID)
        })
    };
    session.samples.sample(
        &mut session.model,
        &player,
        zone,
        hostile_monster,
        game.target.as_deref().and_then(|target| target.selected),
        now,
    );

    let catalog_requested = std::mem::take(catalog_requested);
    if catalog_requested {
        *catalog = Some(CatalogState::default());
        session.model.pause(now);
    }
    let Some(ctx) = ctx else { return };
    let modal = windows.exit_open || modal_open(ctx) || session.samples.server.ready_check();
    #[cfg(feature = "rmlui")]
    let modal = modal || (rml.is_some() && windows.minimap_expanded && !windows.minimap_hidden);
    if let Some(state) = catalog {
        if !focused || !joined || modal {
            #[cfg(feature = "rmlui")]
            rml::blur_search(ctx);
            return;
        }
        #[cfg(feature = "rmlui")]
        let rml_action = rml.as_deref_mut().map(|port| {
            let enabled = was_catalog_visible
                && !catalog_requested
                && same_session
                && !port.native_pointer_blocked()
                && !windows.menu_open
                && !windows.settings_open;
            rml::draw_catalog(ctx, &mut port.arua_catalog, session, state, enabled)
        });
        #[cfg(not(feature = "rmlui"))]
        let rml_action = None;
        let action = rml_action.unwrap_or_else(|| show_catalog(ctx, session, &mut state.search));
        match action {
            CatalogAction::KeepOpen => return,
            CatalogAction::Close => (),
            CatalogAction::Start(lesson) => {
                session.model.start(lesson, false);
                session
                    .samples
                    .movement
                    .reset(zone, player.position.position.xy());
                session.save();
            }
        }
        *catalog = None;
        #[cfg(feature = "rmlui")]
        if let Some(port) = rml {
            port.arua_catalog.visible = false;
            rml::blur_search(ctx);
        }
        return;
    }
    #[cfg(feature = "rmlui")]
    rml::blur_search(ctx);
    let can_show = zone.is_some()
        && !modal
        && !session.samples.combat(now)
        && !game
            .controls
            .is_some_and(|controls| controls.ground.is_active())
        && !game.dnd.is_some_and(|dnd| dnd.dragged_item.is_some())
        && !ctx.memory(|memory| {
            memory.has_focus(egui::Id::new("rose_chat_input")) || memory.any_popup_open()
        });
    if !can_show {
        return;
    }
    let card = if let Some(active) = session.model.active {
        Some(GuideCard::Step(active))
    } else if !session.samples.server.in_dungeon {
        let offered = session.model.offer(player.level.level, now);
        if !npc_dialog && !blocking_windows(&windows, preview_open) {
            offered.map(GuideCard::Offer)
        } else {
            None
        }
    } else {
        None
    };
    #[cfg(feature = "rmlui")]
    let rml_action = rml.map(|port| {
        let enabled = same_session
            && !port.native_pointer_blocked()
            && !windows.menu_open
            && !windows.settings_open;
        *rendered_card = card;
        rml::draw_guide(&mut port.arua_guide, card, previous_card, enabled)
    });
    #[cfg(not(feature = "rmlui"))]
    let rml_action = None;
    let action = rml_action.unwrap_or_else(|| match card {
        Some(GuideCard::Offer(lesson)) => show_offer(ctx, lesson),
        Some(GuideCard::Step(active)) => show_step(ctx, active),
        None => None,
    });
    let position = player.position.position.xy();
    match action {
        Some(HudAction::Start(lesson)) => {
            session.model.start(lesson, true);
            session.samples.movement.reset(zone, position);
            session.save();
        }
        Some(HudAction::Dismiss(lesson)) => {
            session.model.dismiss(lesson, now);
            session.save();
        }
        Some(HudAction::Advance(skip)) if session.model.advance(skip, now) => {
            session.samples.movement.reset(zone, position);
            session.save();
        }
        Some(HudAction::Pause) => session.model.pause(now),
        Some(HudAction::Catalog) => {
            session.model.pause(now);
            *catalog = Some(CatalogState::default());
        }
        Some(HudAction::Open(Panel::CharacterPreview)) => {
            preview_requests.send(CharacterPreviewEvent::Open);
            session.windows.requested = Some(Panel::CharacterPreview);
        }
        Some(HudAction::Open(panel)) => {
            if let Some((_, open)) = open_action(panel) {
                open(&mut windows);
                session.windows.requested = Some(panel);
            }
        }
        _ => {}
    }
}

fn observe_replies(
    session: &mut Session,
    feeds: &mut Feeds,
    entities: Option<&ClientEntityList>,
    windows: &UiStateWindows,
    now: Instant,
    player_id: Option<ClientEntityId>,
) {
    let joined = player_id.is_some();
    const SHOP_REPLY_WINDOW: Duration = Duration::from_secs(8);
    // A request alone can fail (gone/out of range). Use the usual UI's reply,
    // never a guide-initiated network request, and only count one visit.
    for event in feeds.npc_shops.iter() {
        if joined && matches!(event, NpcStoreEvent::OpenClientEntityStore(_)) {
            session.awaiting_npc_shop = Some(now + SHOP_REPLY_WINDOW);
        }
    }
    for event in feeds.player_shops.iter() {
        match *event {
            PersonalStoreEvent::OpenEntityStore(entity) if joined => {
                session.awaiting_player_shop = Some((entity, now + SHOP_REPLY_WINDOW));
            }
            PersonalStoreEvent::SetItemList { .. }
                if session
                    .awaiting_player_shop
                    .take()
                    .is_some_and(|(_, until)| now < until) =>
            {
                session.model.observe(Signal::Open(Panel::PersonalStore));
            }
            _ => {}
        }
    }
    for RoseBrowserEvent(message) in feeds.server.iter() {
        match message {
            ServerMessage::NpcStoreBuyPricesReply { .. }
                if session
                    .awaiting_npc_shop
                    .take()
                    .is_some_and(|until| now < until) =>
            {
                session.model.observe(Signal::Open(Panel::NpcStore));
            }
            ServerMessage::CraftShopInfo {
                store_entity_id, ..
            } if windows.craft_open && !windows.menu_open => {
                if session.awaiting_player_shop.is_some_and(|(entity, until)| {
                    now < until
                        && entities
                            .and_then(|entities| entities.client_entities.get(store_entity_id.0))
                            .copied()
                            .flatten()
                            == Some(entity)
                }) {
                    session.awaiting_player_shop = None;
                    session.model.observe(Signal::Open(Panel::Craft));
                }
            }
            // Both peers receive this confirmation; a trade invite is not enough.
            ServerMessage::TradeAccept { .. } if joined => {
                session.model.observe(Signal::Open(Panel::Trade))
            }
            _ => {}
        }
        session.samples.server.receive(message, player_id, now);
    }
}

fn temp_flag(ctx: &egui::Context, name: &str) -> bool {
    ctx.data(|data| data.get_temp(egui::Id::new(name)).unwrap_or(false))
}

fn modal_open(ctx: &egui::Context) -> bool {
    let screen = ctx.screen_rect().shrink(1.0);
    let backdrops = ["modal_ninput", "inventory_transfer_backdrop"].map(egui::Id::new);
    temp_flag(ctx, "rose_message_box_modal")
        || [
            screen.left_top(),
            screen.right_top(),
            screen.left_bottom(),
            screen.right_bottom(),
        ]
        .into_iter()
        .any(|point| {
            ctx.layer_id_at(point)
                .is_some_and(|layer| backdrops.contains(&layer.id))
        })
}

enum CatalogAction {
    KeepOpen,
    Close,
    Start(usize),
}

fn lesson_groups(search: &str) -> Vec<(&'static str, Vec<usize>)> {
    let query = search.trim().to_lowercase();
    let mut groups: Vec<(&str, Vec<usize>)> = Vec::new();
    for (id, lesson) in lessons()
        .iter()
        .enumerate()
        .filter(|(_, lesson)| lesson.matches(&query))
    {
        if let Some((_, group)) = groups.iter_mut().find(|(name, _)| *name == lesson.category) {
            group.push(id);
        } else {
            groups.push((&lesson.category, vec![id]));
        }
    }
    groups
}

fn lesson_badge(model: &Model, id: usize) -> &'static str {
    let lesson = &lessons()[id];
    if lesson.web_only() {
        "Read (web only)"
    } else {
        match model.status(lesson) {
            Status::New => "Start",
            Status::Started(_) => "Resume",
            Status::Finished => "Replay",
        }
    }
}

fn empty_catalog_label() -> &'static str {
    if lessons().is_empty() {
        "No tutorials available."
    } else {
        "No matching tutorials."
    }
}

fn show_catalog(ctx: &egui::Context, session: &mut Session, search: &mut String) -> CatalogAction {
    let width = (ctx.screen_rect().width() - 24.0).clamp(120.0, 550.0);
    let height = (ctx.screen_rect().height() - 140.0).clamp(60.0, 430.0);
    let mut open =
        !ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
    let mut start = None;
    egui::Window::new("Fairy Tutorials")
        .id(egui::Id::new("arua_tutorial_catalog"))
        .frame(panel())
        .default_pos(ctx.screen_rect().center() - egui::vec2(width * 0.5, (height + 90.0) * 0.5))
        .collapsible(false)
        .resizable(false)
        .open(&mut open)
        .show(ctx, |ui| {
            ui.set_width(width);
            ui.label("Learn a feature with Arua’s Fairy. Pause or skip a step at any time.");
            ui.small("These are the RoseBrowser lessons. See Help → Controls for desktop shortcuts.");
            let mut suggestions = session.model.saved.suggestions;
            if ui.checkbox(&mut suggestions, "Suggest tutorials while I play").changed() {
                session.set_suggestions(suggestions);
            }
            if session.file.is_none() || session.storage_error {
                ui.weak("Progress can only be kept for this session.");
            }
            ui.add(egui::TextEdit::singleline(search).hint_text("Find a tutorial…"));
            ui.separator();
            egui::ScrollArea::vertical().auto_shrink([false, false]).max_height(height).show(ui, |ui| {
                let groups = lesson_groups(search);
                if groups.is_empty() {
                    ui.label(empty_catalog_label());
                }
                for (category, group) in groups {
                    ui.strong(category);
                    for id in group {
                        let lesson = &lessons()[id];
                        let label = format!("{} — {}", lesson.title, lesson_badge(&session.model, id));
                        ui.push_id(&lesson.id, |ui| {
                            if lesson.web_only() {
                                ui.collapsing(label, |ui| {
                                    ui.weak("The native client doesn’t support a second character in the same window.");
                                    for (index, step) in lesson.steps.iter().enumerate() {
                                        ui.label(format!("{}. {}", index + 1, step.text));
                                    }
                                });
                            } else if ui.add(button(label)).clicked() {
                                start = Some(id);
                            }
                        });
                    }
                    ui.add_space(6.0);
                }
            });
        });
    if let Some(id) = start {
        CatalogAction::Start(id)
    } else if open {
        CatalogAction::KeepOpen
    } else {
        CatalogAction::Close
    }
}

enum HudAction {
    Start(usize),
    Dismiss(usize),
    Open(Panel),
    Advance(bool),
    Pause,
    Catalog,
}

fn show_offer(ctx: &egui::Context, lesson: usize) -> Option<HudAction> {
    egui::Area::new("arua_tutorial_offer")
        .anchor(egui::Align2::RIGHT_CENTER, [-12.0, -30.0])
        .movable(false)
        .show(ctx, |ui| {
            panel()
                .show(ui, |ui| {
                    ui.set_max_width(264.0);
                    let mut action = None;
                    ui.horizontal(|ui| {
                        if ui
                            .add(button(format!("Arua’s Fairy\n{}", lessons()[lesson].title)))
                            .clicked()
                        {
                            action = Some(HudAction::Start(lesson));
                        }
                        if ui
                            .add(button("×"))
                            .on_hover_text("Dismiss this suggestion")
                            .clicked()
                        {
                            action = Some(HudAction::Dismiss(lesson));
                        }
                    });
                    action
                })
                .inner
        })
        .inner
}

struct StepView {
    title: &'static str,
    text: &'static str,
    number: usize,
    count: usize,
    waiting: bool,
    checked: bool,
    wait_note: Option<&'static str>,
    dungeon_hint: bool,
    panel: Option<(Panel, &'static str)>,
}

impl StepView {
    fn new(active: Active) -> Self {
        let lesson = &lessons()[active.lesson];
        let step = &lesson.steps[active.step];
        let goal = step.goal();
        let waiting = goal.is_some() && !active.checked;
        Self {
            title: &lesson.title,
            text: &step.text,
            number: active.step + 1,
            count: lesson.steps.len(),
            waiting,
            checked: active.checked,
            wait_note: goal.filter(|_| waiting).and_then(desktop_goal_note),
            dungeon_hint: waiting && step.panel == Some(Panel::DungeonFinder),
            panel: step.panel.and_then(|panel| {
                let label = match panel {
                    Panel::CharacterPreview => "Character Preview",
                    _ => open_action(panel)?.0,
                };
                Some((panel, label))
            }),
        }
    }

    fn status(&self) -> Option<&'static str> {
        if self.waiting {
            Some(self.wait_note.unwrap_or("Try this in game"))
        } else if self.checked {
            Some("✓ Step checked")
        } else {
            None
        }
    }

    fn next_label(&self) -> &'static str {
        if self.waiting {
            "Skip step"
        } else if self.number == self.count {
            "Finish"
        } else {
            "Next"
        }
    }
}

fn show_step(ctx: &egui::Context, active: Active) -> Option<HudAction> {
    let step = StepView::new(active);
    let screen = ctx.screen_rect();
    let width = (screen.width() - 24.0).clamp(120.0, 318.0);
    let mut action = None;
    egui::Window::new("Arua’s Fairy")
        .id(egui::Id::new("arua_tutorial_step"))
        .frame(panel())
        .collapsible(false)
        .resizable(false)
        .default_pos(egui::pos2(
            screen.right() - width - 18.0,
            screen.top() + screen.height() * 0.38,
        ))
        .show(ctx, |ui| {
            ui.set_width(width);
            egui::ScrollArea::vertical()
                .auto_shrink([false, true])
                .max_height((screen.height() * 0.55).max(64.0))
                .show(ui, |ui| {
                    ui.strong(step.title);
                    ui.weak(format!("{} / {}", step.number, step.count));
                    ui.label(step.text);
                    if let Some(status) = step.status() {
                        if step.wait_note.is_some() {
                            ui.weak(status);
                        } else {
                            ui.label(status);
                        }
                    }
                    if step.dungeon_hint {
                        ui.weak("Open Dungeon Finder from the minimap on desktop.");
                    }
                    ui.horizontal_wrapped(|ui| {
                        if let Some((window, label)) = step.panel {
                            if ui.add(button(format!("Open {label}"))).clicked() {
                                action = Some(HudAction::Open(window));
                            }
                        }
                        if ui.add(button(step.next_label())).clicked() {
                            action = Some(HudAction::Advance(step.waiting));
                        }
                        if ui.add(button("Pause")).clicked() {
                            action = Some(HudAction::Pause);
                        }
                        if ui.add(button("All tutorials")).clicked() {
                            action = Some(HudAction::Catalog);
                        }
                    });
                });
        });
    action
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::prelude::{State, Vec3};
    use bevy_egui::{EguiContext, EguiUserTextures};
    use rose_data::ZoneId;
    use rose_game_common::{
        components::{CharacterGender, CharacterInfo, Level},
        messages::{dungeon::DungeonServerMessage, ClientEntityId},
    };

    use crate::components::{Command, Position};

    fn checked(app: &App) -> bool {
        app.world
            .resource::<Tutorials>()
            .session
            .as_ref()
            .unwrap()
            .model
            .active
            .unwrap()
            .checked
    }

    #[test]
    fn game_schedule_observes_movement_and_visits_without_writing_to_the_connection() {
        let mut app = App::new();
        let (client_message_tx, mut outgoing) = tokio::sync::mpsc::unbounded_channel();
        let zone = ZoneId::new(1).unwrap();
        app.add_state::<AppState>()
            .insert_resource(State::new(AppState::Game))
            .insert_resource(GameConnection {
                client_message_tx,
                server_message_rx: crossbeam_channel::unbounded().1,
            })
            .insert_resource(ClientEntityList {
                zone_id: Some(zone),
                ..Default::default()
            })
            .init_resource::<Config>()
            .init_resource::<UiStateWindows>()
            .init_resource::<EguiUserTextures>()
            .add_event::<RoseBrowserEvent>()
            .add_event::<CharacterPreviewEvent>()
            .add_event::<ConversationDialogEvent>()
            .add_event::<LoadZoneEvent>()
            .add_event::<NpcStoreEvent>()
            .add_event::<PersonalStoreEvent>();
        install(&mut app);
        let mut window = EguiContext::default();
        let ctx = window.get_mut().clone();
        app.world.spawn((
            Window {
                focused: true,
                ..Default::default()
            },
            PrimaryWindow,
            window,
        ));
        let player = app
            .world
            .spawn((
                PlayerCharacter,
                CharacterInfo {
                    name: "Guide test".into(),
                    gender: CharacterGender::Female,
                    race: 0,
                    birth_stone: 0,
                    job: 0,
                    face: 0,
                    hair: 0,
                    rank: 0,
                    fame: 0,
                    fame_b: 0,
                    fame_g: 0,
                    revive_zone_id: zone,
                    revive_position: Vec3::ZERO,
                    unique_id: 1,
                },
                Level::default(),
                HealthPoints::new(100),
                Command::with_stop(),
                Position::new(Vec3::ZERO),
                ClientEntity::new(ClientEntityId(1), ClientEntityType::Character),
            ))
            .id();
        let frame = |app: &mut App| ctx.run(egui::RawInput::default(), |_| app.update());
        let shows_text = |frame: &egui::FullOutput, text: &str| {
            frame.shapes.iter().any(
                |shape| matches!(&shape.1, egui::Shape::Text(shape) if shape.galley.text() == text),
            )
        };
        let start = |app: &mut App, id: &str| {
            let index = lessons().iter().position(|lesson| lesson.id == id).unwrap();
            app.world
                .resource_mut::<Tutorials>()
                .session
                .as_mut()
                .unwrap()
                .model
                .start(index, false);
        };

        let _ = frame(&mut app);
        start(&mut app, "first-steps");
        let _ = frame(&mut app);
        assert!(shows_text(&frame(&mut app), "Arua’s Fairy"));
        app.world.get_mut::<Position>(player).unwrap().position.x = 2000.0;
        app.world.send_event(LoadZoneEvent::new(zone));
        assert!(!shows_text(&frame(&mut app), "Arua’s Fairy"));
        let _ = frame(&mut app);
        assert!(!checked(&app), "a same-zone warp isn't walking");
        app.world.get_mut::<Position>(player).unwrap().position.x += 201.0;
        let _ = frame(&mut app);
        assert!(checked(&app));

        app.world
            .send_event(RoseBrowserEvent(ServerMessage::Dungeon(
                DungeonServerMessage::ReadyCheck {
                    dungeon_id: 1,
                    seconds_left: 8,
                    members: vec![],
                },
            )));
        assert!(!shows_text(&frame(&mut app), "Arua’s Fairy"));
        assert!(checked(&app), "hiding a step does not reset progress");
        app.world
            .send_event(RoseBrowserEvent(ServerMessage::Dungeon(
                DungeonServerMessage::ReadyCheckEnd { success: false },
            )));
        assert!(shows_text(&frame(&mut app), "Arua’s Fairy"));

        start(&mut app, "npc-shops");
        app.world
            .send_event(NpcStoreEvent::OpenClientEntityStore(ClientEntityId(2)));
        let _ = frame(&mut app);
        assert!(!checked(&app), "requests alone don't prove a visit");
        app.world
            .send_event(RoseBrowserEvent(ServerMessage::NpcStoreBuyPricesReply {
                prices: vec![],
            }));
        let _ = frame(&mut app);
        assert!(checked(&app));
        assert!(matches!(
            outgoing.try_recv(),
            Err(tokio::sync::mpsc::error::TryRecvError::Empty)
        ));
        #[cfg(feature = "rmlui")]
        {
            let mut port = RmlUiPort::default();
            port.arua_guide.ready = true;
            port.arua_catalog.ready = true;
            app.world.insert_resource(port);
            assert!(!shows_text(&frame(&mut app), "Arua’s Fairy"));
            assert!(app.world.resource::<RmlUiPort>().arua_guide.visible);
            assert!(checked(&app));
            app.world.resource_mut::<Tutorials>().request_catalog();
            assert!(!shows_text(&frame(&mut app), "Fairy Tutorials"));
            let port = app.world.resource::<RmlUiPort>();
            assert!(!port.arua_guide.visible);
            assert!(port.arua_catalog.visible);
        }
        app.world.remove_resource::<GameConnection>();
        assert!(!shows_text(&frame(&mut app), "Arua’s Fairy"));
        assert!(app.world.resource::<Tutorials>().session.is_none());
        #[cfg(feature = "rmlui")]
        {
            let port = app.world.resource::<RmlUiPort>();
            assert!(!port.arua_guide.visible && !port.arua_catalog.visible);
        }
    }
}
