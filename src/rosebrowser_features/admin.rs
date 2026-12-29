use std::time::Instant;

use bevy::{
    ecs::{component::Tick, system::SystemParam},
    prelude::{
        in_state, App, AssetServer, Assets, DetectChanges, Entity, EventReader, Image,
        IntoSystemConfigs, OnExit, Query, Res, ResMut, Resource, State, Update, With,
    },
};
use bevy_egui::{egui, EguiContexts};
use rose_game_common::messages::client::ClientMessage;
use tokio::sync::mpsc::WeakUnboundedSender;

use crate::{
    components::PlayerCharacter,
    events::ChatboxEvent,
    model_loader::MountAppearanceCatalog,
    resources::{Account, AppState, GameConnection, GameData, UiResources, VfsResource},
    ui::{rose_style, ui_game_menu_system, ui_message_box_system, ui_number_input_dialog_system},
    UiSystemSets,
};

mod catalogs;
mod command;
mod form;
mod panel;
mod replies;
#[cfg(feature = "rmlui")]
mod rml;

use catalogs::MapAssets;
use command::{Command, Policy, Prepared, QueryKind};
use panel::{GameCatalogs, View};
use replies::Replies;

pub(crate) const SUPPORT_ROSTER_SENDER: &str = "Support Panel";

pub(crate) fn install(app: &mut App) {
    app.init_resource::<AdminPanel>()
        .add_systems(OnExit(AppState::Game), reset)
        .add_systems(
            Update,
            ui_system
                .after(ui_game_menu_system)
                .after(ui_message_box_system)
                .after(ui_number_input_dialog_system)
                .in_set(UiSystemSets::UiLast)
                .run_if(in_state(AppState::Game)),
        );
}

#[derive(SystemParam)]
struct AdminAccess<'w, 's> {
    state: Res<'w, State<AppState>>,
    account: Option<Res<'w, Account>>,
    connection: Option<Res<'w, GameConnection>>,
    player: Query<'w, 's, Entity, With<PlayerCharacter>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PanelMode {
    Admin,
    Support,
}

impl PanelMode {
    fn menu_label(self) -> &'static str {
        match self {
            Self::Admin => "Admin",
            Self::Support => SUPPORT_ROSTER_SENDER,
        }
    }
}

struct ActiveSession<'a> {
    mode: PanelMode,
    account: &'a str,
    account_changed: Tick,
    connection: &'a GameConnection,
    player: Entity,
}

impl AdminAccess<'_, '_> {
    fn current(&self) -> Option<ActiveSession<'_>> {
        let account = self.account.as_ref()?;
        let connection = self.connection.as_deref()?;
        if *self.state.get() != AppState::Game || connection.client_message_tx.is_closed() {
            return None;
        }
        let mode = if account.is_admin {
            PanelMode::Admin
        } else if account.is_support {
            PanelMode::Support
        } else {
            return None;
        };
        Some(ActiveSession {
            mode,
            account: &account.username,
            account_changed: account.last_changed(),
            connection,
            player: self.player.get_single().ok()?,
        })
    }
}

struct Session {
    mode: PanelMode,
    account: String,
    account_changed: Tick,
    connection: WeakUnboundedSender<ClientMessage>,
    player: Entity,
}

impl Session {
    fn new(active: &ActiveSession<'_>) -> Self {
        Self {
            mode: active.mode,
            account: active.account.into(),
            account_changed: active.account_changed,
            connection: active.connection.client_message_tx.downgrade(),
            player: active.player,
        }
    }

    fn matches(&self, active: &ActiveSession<'_>) -> bool {
        self.mode == active.mode
            && self.account == active.account
            && self.account_changed == active.account_changed
            && self.player == active.player
            && self
                .connection
                .upgrade()
                .is_some_and(|tx| tx.same_channel(&active.connection.client_message_tx))
    }
}

#[derive(Default, Resource)]
struct AdminPanel {
    session: Option<Session>,
    window_generation: u64,
    open: bool,
    view: View,
    confirmation: Option<Prepared>,
    replies: Replies,
    feedback: Option<&'static str>,
    #[cfg(feature = "rmlui")]
    rml: rml::State,
}

enum Intent {
    Request(Command),
    Confirm,
    Cancel,
}

impl AdminPanel {
    fn is_support(&self) -> bool {
        self.session
            .as_ref()
            .is_some_and(|session| session.mode == PanelMode::Support)
    }

    fn title(&self) -> &'static str {
        if self.is_support() {
            PanelMode::Support.menu_label()
        } else {
            "GM Panel"
        }
    }

    fn confirmation_title(&self) -> &str {
        self.confirmation
            .as_ref()
            .and_then(|prepared| prepared.kick_prompt.as_deref())
            .unwrap_or("Confirm GM command")
    }

    fn close(&mut self) {
        self.open = false;
        self.window_generation = self.window_generation.wrapping_add(1);
        self.view = View::default();
        self.confirmation = None;
        self.replies = Replies::default();
        self.feedback = None;
        #[cfg(feature = "rmlui")]
        self.rml.close();
    }

    fn synchronize(&mut self, active: Option<&ActiveSession<'_>>) -> bool {
        if let Some(active) = active {
            if !self
                .session
                .as_ref()
                .is_some_and(|session| session.matches(active))
            {
                self.close();
                self.session = Some(Session::new(active));
            }
            true
        } else {
            if self.session.take().is_some() {
                self.close();
            }
            false
        }
    }

    fn handle(&mut self, intent: Intent, access: &AdminAccess<'_, '_>, now: Instant) {
        if !self.open {
            return;
        }
        // Re-read both authority and session identity at dispatch, including on
        // the confirmation click. The snapshot can never move to a new connection.
        let Some(active) = access.current().filter(|active| {
            self.session
                .as_ref()
                .is_some_and(|session| session.matches(active))
        }) else {
            self.synchronize(None);
            return;
        };
        let prepared = match intent {
            Intent::Request(command) if self.confirmation.is_none() => {
                let support_teleport =
                    active.mode == PanelMode::Support && matches!(command, Command::MoveMap(..));
                if active.mode == PanelMode::Support
                    && !support_teleport
                    && !matches!(
                        command,
                        Command::SupportKick(_) | Command::Query(QueryKind::SupportPlayers)
                    )
                {
                    return;
                }
                match command.prepare() {
                    Ok(prepared) if prepared.policy == Policy::Confirm && !support_teleport => {
                        self.feedback = None;
                        self.confirmation = Some(prepared);
                        #[cfg(feature = "rmlui")]
                        self.rml.disarm();
                        return;
                    }
                    Ok(prepared) => prepared,
                    Err(error) => {
                        self.feedback = Some(error);
                        return;
                    }
                }
            }
            Intent::Confirm => {
                let Some(prepared) = self.confirmation.take() else {
                    return;
                };
                #[cfg(feature = "rmlui")]
                self.rml.disarm();
                prepared
            }
            Intent::Cancel => {
                self.confirmation = None;
                #[cfg(feature = "rmlui")]
                self.rml.disarm();
                return;
            }
            Intent::Request(_) => return,
        };
        let query = match prepared.policy {
            Policy::Read(Some(kind)) => {
                if self.replies.waiting().is_some() {
                    return;
                }
                Some(kind)
            }
            _ => None,
        };
        if active
            .connection
            .client_message_tx
            .send(ClientMessage::Chat {
                text: prepared.text,
            })
            .is_err()
        {
            self.synchronize(None);
            return;
        }
        if let Some(query) = query {
            self.replies.start(query, now);
        }
        self.feedback = (query != Some(QueryKind::SupportPlayers))
            .then_some("Sent to the game server. See game chat for command feedback.");
    }
}

#[derive(SystemParam)]
pub struct AdminMenu<'w, 's> {
    access: AdminAccess<'w, 's>,
    panel: Option<ResMut<'w, AdminPanel>>,
}

impl AdminMenu<'_, '_> {
    fn mode(&mut self) -> Option<PanelMode> {
        let panel = self.panel.as_deref_mut()?;
        let active = self.access.current();
        panel.synchronize(active.as_ref());
        active.map(|active| active.mode)
    }

    pub(crate) fn launcher_label(&mut self) -> Option<&'static str> {
        self.mode().map(|mode| match mode {
            PanelMode::Admin => "Admin Panel",
            PanelMode::Support => mode.menu_label(),
        })
    }

    pub(crate) fn draw_button(&mut self, ui: &mut egui::Ui) {
        if let Some(mode) = self.mode() {
            self.button(ui, mode.menu_label());
        }
    }

    pub(crate) fn draw_legacy_button(&mut self, ctx: &egui::Context, menu: egui::Rect) {
        let Some(mode) = self.mode() else {
            return;
        };
        let screen = ctx.screen_rect();
        let position = if menu.top() >= screen.top() + 38.0 {
            egui::pos2(menu.left(), menu.top() - 38.0)
        } else if menu.left() >= screen.left() + 120.0 {
            egui::pos2(menu.left() - 120.0, menu.top())
        } else if menu.right() <= screen.right() - 120.0 {
            egui::pos2(menu.right() + 4.0, menu.top())
        } else {
            egui::pos2(menu.left(), menu.bottom() + 4.0)
        };
        egui::Area::new(egui::Id::new("legacy admin menu entry"))
            .fixed_pos(position)
            .show(ctx, |ui| {
                rose_style::panel().show(ui, |ui| self.button(ui, mode.menu_label()));
            });
    }

    pub(crate) fn toggle_from_menu(&mut self) {
        if self.mode().is_some() {
            self.toggle();
        }
    }

    fn toggle(&mut self) {
        if let Some(panel) = self.panel.as_deref_mut() {
            if panel.open {
                panel.close();
            } else {
                panel.open = true;
            }
        }
    }

    fn button(&mut self, ui: &mut egui::Ui, label: &'static str) {
        let mut button = rose_style::button(label).min_size(egui::vec2(100.0, 0.0));
        if self.panel.as_ref().is_some_and(|panel| panel.open) {
            button = button.fill(ui.visuals().selection.bg_fill);
        }
        if ui.add(button).clicked() {
            self.toggle();
        }
    }
}

fn reset(
    mut panel: ResMut<AdminPanel>,
    #[cfg(feature = "rmlui")] mut rml: rml::Inputs,
    #[cfg(feature = "rmlui")] mut egui: EguiContexts,
) {
    panel.synchronize(None);
    #[cfg(feature = "rmlui")]
    rml.hide(&mut panel.rml, &mut egui);
}

#[derive(SystemParam)]
struct Catalogs<'w> {
    game: Option<Res<'w, GameData>>,
    sprites: Option<Res<'w, UiResources>>,
    mounts: Option<Res<'w, MountAppearanceCatalog>>,
    vfs: Option<Res<'w, VfsResource>>,
    asset_server: Option<Res<'w, AssetServer>>,
    images: Option<Res<'w, Assets<Image>>>,
}

impl Catalogs<'_> {
    fn current(&self) -> Option<GameCatalogs<'_>> {
        let maps = || {
            Some(MapAssets {
                vfs: self.vfs.as_deref()?,
                server: self.asset_server.as_deref()?,
                images: self.images.as_deref()?,
            })
        };
        Some(GameCatalogs {
            game: self.game.as_deref()?,
            sprites: self.sprites.as_deref(),
            mounts: self.mounts.as_deref(),
            maps: maps(),
        })
    }
}

fn ui_system(
    mut panel: ResMut<AdminPanel>,
    access: AdminAccess,
    mut egui: EguiContexts,
    catalogs: Catalogs,
    mut chat: EventReader<ChatboxEvent>,
    #[cfg(feature = "rmlui")] mut rml: rml::Inputs,
) {
    if !panel.synchronize(access.current().as_ref()) || !panel.open {
        chat.clear();
        #[cfg(feature = "rmlui")]
        rml.hide(&mut panel.rml, &mut egui);
        return;
    }
    let now = Instant::now();
    panel.replies.expire(now);
    for event in chat.iter() {
        panel.replies.receive(event);
    }

    let catalogs = catalogs.current();
    #[cfg(feature = "rmlui")]
    if rml.show(&mut panel, &access, &mut egui, catalogs.as_ref(), now) {
        return;
    }

    let panel = &mut *panel;
    let mut open = panel.open;
    let ctx = egui.ctx_mut().clone();
    let intent = egui::Window::new(panel.title())
        .id(egui::Id::new(("gm panel", panel.window_generation)))
        .open(&mut open)
        .frame(rose_style::panel())
        .default_width(430.0)
        .vscroll(true)
        .show(&ctx, |ui| {
            if let Some(prepared) = &panel.confirmation {
                ui.heading(panel.confirmation_title());
                ui.label("This changes game state. Review the exact command before sending:");
                ui.monospace(&prepared.text);
                return ui
                    .horizontal(|ui| {
                        if ui.button("Cancel").clicked() {
                            Some(Intent::Cancel)
                        } else if ui.button("Confirm and send").clicked() {
                            Some(Intent::Confirm)
                        } else {
                            None
                        }
                    })
                    .inner;
            }
            let request = if panel.is_support() {
                ui.strong("Commands");
                ui.separator();
                panel
                    .view
                    .draw_support(ui, catalogs.as_ref(), &panel.replies)
            } else if let Some(catalogs) = catalogs.as_ref() {
                panel.view.draw(ui, &mut egui, catalogs, &panel.replies)
            } else {
                ui.label("Game catalogs are unavailable.");
                None
            };
            if let Some(error) = panel.replies.error {
                ui.label(error);
            }
            if let Some(feedback) = panel.feedback {
                ui.label(feedback);
            }
            request.map(Intent::Request)
        })
        .and_then(|window| window.inner.flatten());

    if !open {
        panel.close();
    } else if let Some(intent) = intent {
        panel.handle(intent, &access, now);
    }
}

#[cfg(test)]
mod tests;
