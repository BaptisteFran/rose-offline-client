use std::time::Duration;

#[cfg(feature = "rmlui")]
use bevy::prelude::ResMut;
use bevy::prelude::{Entity, Local, Query, Res, Time, With};
use bevy_egui::{egui, EguiContexts};
use rose_game_common::messages::client::ClientMessage;

#[cfg(feature = "rmlui")]
use crate::rmlui::RmlUiPort;
use crate::{
    components::{ClientEntity, Dead, PlayerCharacter},
    resources::{GameConnection, UiTheme},
    Config,
};

use super::{ui_drag_and_drop_system::ui_modal_open, UiStateWindows};

const DEATH_MESSAGE: &str = "You have died.";
const RETRY_AFTER: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RespawnChoice {
    SaveTown,
    CurrentField,
}

impl RespawnChoice {
    fn label(self) -> &'static str {
        match self {
            Self::SaveTown => "Save Town",
            Self::CurrentField => "Current Field",
        }
    }

    fn message(self) -> ClientMessage {
        match self {
            Self::SaveTown => ClientMessage::ReviveSaveZone,
            Self::CurrentField => ClientMessage::ReviveCurrentZone,
        }
    }

    #[cfg(feature = "rmlui")]
    fn from_activation(id: &str) -> Option<Self> {
        match id {
            "respawn-save-town" => Some(Self::SaveTown),
            "respawn-current-field" => Some(Self::CurrentField),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RespawnStatus {
    Disconnected,
    Joining,
    Requested,
    Ready,
}

impl RespawnStatus {
    fn text(self) -> &'static str {
        match self {
            Self::Disconnected => "Not connected.",
            Self::Joining => "Waiting to join the zone…",
            Self::Requested => "Respawn requested…",
            Self::Ready => "",
        }
    }
}

#[derive(Default)]
pub struct RespawnState {
    retry_at: Option<(Entity, Duration)>,
}

impl RespawnState {
    fn status(
        &mut self,
        (player, joined): (Entity, bool),
        connection: Option<&GameConnection>,
        now: Duration,
    ) -> RespawnStatus {
        if !connection.is_some_and(|connection| !connection.client_message_tx.is_closed()) {
            self.retry_at = None;
            RespawnStatus::Disconnected
        } else if !joined {
            self.retry_at = None;
            RespawnStatus::Joining
        } else if self
            .retry_at
            .is_some_and(|(entity, time)| entity == player && now < time)
        {
            RespawnStatus::Requested
        } else {
            self.retry_at = None;
            RespawnStatus::Ready
        }
    }

    fn submit(
        &mut self,
        player: (Entity, bool),
        connection: Option<&GameConnection>,
        now: Duration,
        choice: RespawnChoice,
    ) -> RespawnStatus {
        let status = self.status(player, connection, now);
        if status != RespawnStatus::Ready {
            return status;
        }
        if let Some(connection) = connection {
            if connection.client_message_tx.send(choice.message()).is_ok() {
                // Wait for the server without letting a double click request two teleports.
                // A sealed arena can refuse the request without changing the player's state.
                self.retry_at = Some((player.0, now + RETRY_AFTER));
                return RespawnStatus::Requested;
            }
        }
        RespawnStatus::Disconnected
    }
}

fn show_egui(ctx: &egui::Context, theme: UiTheme, status: RespawnStatus) -> Option<RespawnChoice> {
    use egui::{Color32, Stroke};

    let rgba = Color32::from_rgba_unmultiplied;
    let (panel, edge, well, text, button, radius, height) = match theme {
        UiTheme::Modern => (
            rgba(7, 42, 47, 237),
            rgba(223, 206, 155, 148),
            rgba(5, 35, 39, 166),
            Color32::from_rgb(245, 237, 218),
            Color32::from_rgb(27, 83, 87),
            8.0,
            44.0,
        ),
        UiTheme::Classic => (
            rgba(50, 50, 50, 179),
            Color32::BLACK,
            rgba(20, 20, 20, 116),
            Color32::WHITE,
            Color32::from_rgb(125, 62, 44),
            5.0,
            22.0,
        ),
    };
    let width = (ctx.screen_rect().width() - 20.0).clamp(0.0, 288.0);
    let frame = egui::Frame::none()
        .fill(panel)
        .stroke(Stroke::new(1.0_f32, edge))
        .rounding(radius)
        .inner_margin(5.0);
    egui::Window::new("Respawn")
        .frame(frame)
        .title_bar(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
        .show(ctx, |ui| {
            ui.set_width(width);
            ui.spacing_mut().item_spacing = egui::vec2(5.0, 5.0);
            egui::Frame::none()
                .fill(well)
                .rounding(5.0)
                .inner_margin(egui::style::Margin::symmetric(5.0, 20.0))
                .show(ui, |ui| {
                    ui.set_width((width - 10.0).max(0.0));
                    ui.vertical_centered(|ui| {
                        ui.label(egui::RichText::new(DEATH_MESSAGE).strong().color(text))
                    });
                });
            if status != RespawnStatus::Ready {
                ui.vertical_centered(|ui| ui.weak(status.text()));
            }
            ui.horizontal(|ui| {
                let size = egui::vec2((width - 5.0).max(0.0) * 0.5, height);
                [RespawnChoice::SaveTown, RespawnChoice::CurrentField]
                    .map(|choice| {
                        ui.allocate_ui_with_layout(
                            size,
                            egui::Layout::top_down(egui::Align::Center),
                            |ui| {
                                ui.set_width(size.x);
                                ui.add_enabled(
                                    status == RespawnStatus::Ready,
                                    egui::Button::new(
                                        egui::RichText::new(choice.label()).color(text),
                                    )
                                    .fill(button)
                                    .stroke(Stroke::new(1.0_f32, edge))
                                    .min_size(size)
                                    .wrap(true),
                                )
                                .clicked()
                                .then_some(choice)
                            },
                        )
                        .inner
                    })
                    .into_iter()
                    .flatten()
                    .next()
            })
            .inner
        })
        .and_then(|response| response.inner)
        .flatten()
}

pub fn ui_respawn_system(
    query_player_dead: Query<(Entity, Option<&ClientEntity>), (With<PlayerCharacter>, With<Dead>)>,
    mut egui_context: EguiContexts,
    game_connection: Option<Res<GameConnection>>,
    mut state: Local<RespawnState>,
    time: Res<Time>,
    config: Res<Config>,
    windows: Res<UiStateWindows>,
    #[cfg(feature = "rmlui")] mut rml_ui: Option<ResMut<RmlUiPort>>,
) {
    let Ok((player, client_entity)) = query_player_dead.get_single() else {
        state.retry_at = None;
        #[cfg(feature = "rmlui")]
        if let Some(port) = rml_ui.as_deref_mut() {
            port.respawn.visible = false;
            port.respawn.take_clicks();
        }
        return;
    };
    let player = (player, client_entity.is_some());
    let connection = game_connection.as_deref();
    let now = time.elapsed();
    let status = state.status(player, connection, now);
    let ctx = egui_context.ctx_mut();
    let blocked = ui_modal_open(ctx, &windows);

    #[cfg(feature = "rmlui")]
    if let Some(port) = rml_ui.as_deref_mut().filter(|port| port.respawn.ready) {
        let can_activate = port.respawn.visible && !port.native_pointer_blocked() && !blocked;
        let clicks = port.respawn.take_clicks();
        let choice = clicks
            .iter()
            .find_map(|id| RespawnChoice::from_activation(id));
        let status = match choice.filter(|_| can_activate) {
            Some(choice) => state.submit(player, connection, now, choice),
            None => status,
        };
        port.respawn.visible = true;
        port.respawn.set_class(
            "respawn-window",
            "respawn-unavailable",
            status != RespawnStatus::Ready,
        );
        port.respawn
            .set_class("respawn-status", "respawn-hidden", status.text().is_empty());
        port.respawn.set_text("respawn-status", status.text());
        return;
    }

    if !blocked {
        if let Some(choice) = show_egui(ctx, config.interface.ui_theme, status) {
            state.submit(player, connection, now, choice);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn respawn_buttons_send_the_selected_destination_and_wait_for_ack() {
        let (client_message_tx, mut sent) = tokio::sync::mpsc::unbounded_channel();
        let (_server_tx, server_message_rx) = crossbeam_channel::unbounded();
        let connection = GameConnection {
            client_message_tx,
            server_message_rx,
        };
        let player = Entity::from_raw(1);
        let mut state = RespawnState::default();
        let start = Duration::from_secs(30);

        assert_eq!(
            state.status((player, true), None, start),
            RespawnStatus::Disconnected
        );
        assert_eq!(
            state.submit(
                (player, false),
                Some(&connection),
                start,
                RespawnChoice::SaveTown
            ),
            RespawnStatus::Joining
        );
        assert!(sent.try_recv().is_err());
        assert_eq!(
            state.submit(
                (player, true),
                Some(&connection),
                start,
                RespawnChoice::SaveTown
            ),
            RespawnStatus::Requested
        );
        assert!(matches!(sent.try_recv(), Ok(ClientMessage::ReviveSaveZone)));
        assert_eq!(
            state.submit(
                (player, true),
                Some(&connection),
                start,
                RespawnChoice::CurrentField
            ),
            RespawnStatus::Requested
        );
        assert!(sent.try_recv().is_err());
        assert_eq!(
            state.submit(
                (player, true),
                Some(&connection),
                start + RETRY_AFTER,
                RespawnChoice::CurrentField
            ),
            RespawnStatus::Requested
        );
        assert!(matches!(
            sent.try_recv(),
            Ok(ClientMessage::ReviveCurrentZone)
        ));
        assert_eq!(
            state.status((player, false), Some(&connection), start + RETRY_AFTER),
            RespawnStatus::Joining
        );
        assert_eq!(
            state.status((player, true), Some(&connection), start + RETRY_AFTER),
            RespawnStatus::Ready
        );
        drop(sent);
        assert_eq!(
            state.status((player, true), Some(&connection), start + RETRY_AFTER),
            RespawnStatus::Disconnected
        );
    }

    #[test]
    fn egui_respawn_buttons_fit_and_only_respond_when_ready() {
        for (theme, width) in [UiTheme::Modern, UiTheme::Classic]
            .into_iter()
            .flat_map(|theme| [800.0, 148.0].map(|width| (theme, width)))
        {
            let ctx = egui::Context::default();
            let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, 420.0));
            let frame = |status, events| {
                let mut choice = None;
                let output = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(screen),
                        events,
                        ..Default::default()
                    },
                    |ctx| choice = show_egui(ctx, theme, status),
                );
                (choice, output)
            };
            for status in [RespawnStatus::Joining, RespawnStatus::Ready] {
                frame(status, vec![]);
                let (_, output) = frame(status, vec![]);
                for choice in [RespawnChoice::SaveTown, RespawnChoice::CurrentField] {
                    let label = output
                        .shapes
                        .iter()
                        .find_map(|shape| match &shape.1 {
                            egui::Shape::Text(text) if text.galley.text() == choice.label() => {
                                Some(egui::Rect::from_min_size(text.pos, text.galley.size()))
                            }
                            _ => None,
                        })
                        .expect("a displayed respawn button label");
                    assert!(
                        screen.contains_rect(label),
                        "{theme:?} {width}px: {label:?}"
                    );
                    let pos = label.center();
                    let button = |pressed| egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    };
                    frame(status, vec![egui::Event::PointerMoved(pos), button(true)]);
                    let (clicked, _) = frame(status, vec![button(false)]);
                    assert_eq!(clicked, (status == RespawnStatus::Ready).then_some(choice));
                }
            }
        }
    }

    #[cfg(feature = "rmlui")]
    #[test]
    fn rml_activations_map_only_the_two_respawn_buttons() {
        assert_eq!(
            RespawnChoice::from_activation("respawn-save-town"),
            Some(RespawnChoice::SaveTown)
        );
        assert_eq!(
            RespawnChoice::from_activation("respawn-current-field"),
            Some(RespawnChoice::CurrentField)
        );
        assert_eq!(RespawnChoice::from_activation("respawn-window"), None);
    }
}
