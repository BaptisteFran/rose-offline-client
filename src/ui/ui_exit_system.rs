use std::time::{Duration, Instant};

use bevy::{
    app::AppExit,
    prelude::{Assets, EventWriter, Local, NextState, Res, ResMut, State},
};
use bevy_egui::{egui, EguiContexts};
use rose_game_common::messages::client::ClientMessage;

use crate::{
    events::MessageBoxEvent,
    resources::{AppState, GameConnection, UiResources},
    ui::{
        rose_style,
        widgets::{DataBindings, Dialog},
        UiSoundEvent, UiStateWindows,
    },
};

#[cfg(feature = "rmlui")]
use crate::rmlui::{Panel, RmlUiPort};

#[cfg(feature = "rmlui")]
use super::ui_message_box_system::modal_message_box_open;

const IID_BTN_EXIT: i32 = 10;
const IID_BTN_BACK: i32 = 11;
const IID_BTN_CHAR_SELECT: i32 = 12;
const IID_BTN_CLOSE: i32 = 13;
const DISCONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const NOT_CONNECTED_HINT: &str = "Not connected to the game server";

#[derive(Clone, Copy)]
enum DisconnectAction {
    CharacterSelect,
    Login,
    Quit,
}

impl DisconnectAction {
    fn send(self, connection: Option<&GameConnection>) -> bool {
        let message = match self {
            Self::CharacterSelect => ClientMessage::ReturnToCharacterSelect,
            Self::Login | Self::Quit => ClientMessage::Logout,
        };
        connection.is_some_and(|connection| connection.client_message_tx.send(message).is_ok())
    }
}

enum SystemMenuAction {
    Options,
    Support,
    Disconnect(DisconnectAction),
    Close,
}

impl SystemMenuAction {
    #[cfg(feature = "rmlui")]
    fn from_click(id: &str, can_disconnect: bool) -> Option<Self> {
        Some(match id {
            "system-menu-options" => Self::Options,
            "system-menu-support" => Self::Support,
            "system-menu-character-select" if can_disconnect => {
                Self::Disconnect(DisconnectAction::CharacterSelect)
            }
            "system-menu-logout" if can_disconnect => Self::Disconnect(DisconnectAction::Login),
            "system-menu-close" => Self::Close,
            _ => return None,
        })
    }

    fn apply(
        self,
        windows: &mut UiStateWindows,
        message_box_events: &mut EventWriter<MessageBoxEvent>,
    ) -> Option<DisconnectAction> {
        match self {
            Self::Options => {
                windows.settings_open = true;
                windows.exit_open = false;
            }
            Self::Support => show_message(message_box_events, "Support is not available yet."),
            Self::Disconnect(action) => return Some(action),
            Self::Close => windows.exit_open = false,
        }
        None
    }
}

#[derive(Default)]
pub struct ExitState {
    pending: Option<(DisconnectAction, Instant)>,
}

fn show_message(events: &mut EventWriter<MessageBoxEvent>, message: &str) {
    events.send(MessageBoxEvent::Show {
        message: message.to_owned(),
        modal: true,
        ok: None,
        cancel: None,
    });
}

fn draw_legacy_exit(
    ctx: &egui::Context,
    dialog: &Dialog,
    open: &mut bool,
    ui_sound_events: &mut EventWriter<UiSoundEvent>,
) -> Option<DisconnectAction> {
    let mut responses = [
        (IID_BTN_CLOSE, None),
        (IID_BTN_BACK, None),
        (IID_BTN_CHAR_SELECT, None),
        (IID_BTN_EXIT, None),
    ];
    egui::Window::new("System Exit")
        .frame(egui::Frame::none())
        .open(open)
        .title_bar(false)
        .resizable(false)
        .default_width(dialog.width)
        .default_height(dialog.height)
        .show(ctx, |ui| {
            let mut bindings = responses.each_mut().map(|(id, response)| (*id, response));
            dialog.draw(
                ui,
                DataBindings {
                    sound_events: Some(ui_sound_events),
                    response: &mut bindings,
                    ..Default::default()
                },
                |_, _| {},
            );
        });

    let button = responses.into_iter().find_map(|(id, response)| {
        response
            .is_some_and(|response| response.clicked())
            .then_some(id)
    });
    match button {
        Some(IID_BTN_CLOSE | IID_BTN_BACK) => {
            *open = false;
            None
        }
        Some(IID_BTN_CHAR_SELECT) => Some(DisconnectAction::CharacterSelect),
        Some(IID_BTN_EXIT) => Some(DisconnectAction::Quit),
        _ => None,
    }
}

#[cfg(feature = "rmlui")]
fn draw_rml_exit(
    ctx: &egui::Context,
    panel: &mut Panel,
    can_disconnect: bool,
) -> Option<SystemMenuAction> {
    let clicks = panel.take_clicks();
    // A native message box can open before we consume the previous frame's click.
    if modal_message_box_open(ctx) {
        return None;
    }
    for id in ["system-menu-character-select", "system-menu-logout"] {
        panel.set_class(id, "disabled", !can_disconnect);
        if !can_disconnect && panel.hovered() == Some(id) {
            egui::show_tooltip_at_pointer(ctx, egui::Id::new(id), |ui| {
                ui.label(NOT_CONNECTED_HINT);
            });
        }
    }
    clicks
        .iter()
        .find_map(|id| SystemMenuAction::from_click(id, can_disconnect))
}

fn draw_native_exit(ctx: &egui::Context, can_disconnect: bool) -> Option<SystemMenuAction> {
    let mut open = true;
    let action = egui::Window::new("System Menu")
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .frame(rose_style::panel())
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .show(ctx, |ui| {
            let button = |label| rose_style::button(label).min_size(egui::vec2(220.0, 20.0));
            if ui.add(button("Options")).clicked() {
                return Some(SystemMenuAction::Options);
            }
            let support_clicked = ui.add(button("Support")).clicked();
            for (label, action) in [
                ("Character Select", DisconnectAction::CharacterSelect),
                ("Logout", DisconnectAction::Login),
            ] {
                if ui
                    .add_enabled(can_disconnect, button(label))
                    .on_disabled_hover_text(NOT_CONNECTED_HINT)
                    .clicked()
                {
                    return Some(SystemMenuAction::Disconnect(action));
                }
            }
            support_clicked.then_some(SystemMenuAction::Support)
        })
        .and_then(|response| response.inner.flatten());
    if open {
        action
    } else {
        Some(SystemMenuAction::Close)
    }
}

pub fn ui_exit_system(
    mut ui_state: Local<ExitState>,
    mut egui_context: EguiContexts,
    mut ui_state_windows: ResMut<UiStateWindows>,
    mut ui_sound_events: EventWriter<UiSoundEvent>,
    mut exit_events: EventWriter<AppExit>,
    mut message_box_events: EventWriter<MessageBoxEvent>,
    ui_resources: Res<UiResources>,
    dialog_assets: Res<Assets<Dialog>>,
    game_connection: Option<Res<GameConnection>>,
    app_state: Res<State<AppState>>,
    mut next_state: ResMut<NextState<AppState>>,
    #[cfg(feature = "rmlui")] mut port: Option<ResMut<RmlUiPort>>,
) {
    let in_game = matches!(app_state.get(), AppState::Game);
    #[cfg(feature = "rmlui")]
    let mut panel = port
        .as_deref_mut()
        .map(|port| &mut port.system_menu)
        .filter(|panel| panel.ready);
    #[cfg(feature = "rmlui")]
    if let Some(panel) = panel.as_deref_mut() {
        panel.visible = in_game && ui_state.pending.is_none() && ui_state_windows.exit_open;
        if !panel.visible {
            panel.take_clicks();
        }
    }

    if !in_game {
        ui_state.pending = None;
        ui_state_windows.exit_open = false;
        return;
    }

    if let Some((action, started)) = ui_state.pending {
        ui_state_windows.exit_open = false;
        if game_connection.is_none() && !matches!(action, DisconnectAction::CharacterSelect) {
            ui_state.pending = None;
            if matches!(action, DisconnectAction::Quit) {
                exit_events.send(AppExit);
            } else {
                // The normal login-entry path also tears down the world connection.
                next_state.set(AppState::GameLogin);
            }
        } else if started.elapsed() >= DISCONNECT_TIMEOUT {
            ui_state.pending = None;
            if game_connection.is_none() {
                next_state.set(AppState::GameLogin);
                show_message(
                    &mut message_box_events,
                    "Character Select did not respond. Please log in again.",
                );
            } else {
                show_message(
                    &mut message_box_events,
                    "The server did not disconnect. Please try again.",
                );
            }
        } else {
            // Return to Character Select completes on the world connection, not on this request.
            egui::Window::new("Disconnecting…")
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .frame(rose_style::panel())
                .collapsible(false)
                .resizable(false)
                .show(egui_context.ctx_mut(), |ui| {
                    ui.label("Waiting for the server…");
                });
        }
        return;
    }

    if !ui_state_windows.exit_open {
        return;
    }
    let ctx = egui_context.ctx_mut();
    let connection = game_connection.as_deref();
    let can_disconnect =
        connection.is_some_and(|connection| !connection.client_message_tx.is_closed());
    #[cfg(feature = "rmlui")]
    let rml_action = panel
        .as_deref_mut()
        .map(|panel| draw_rml_exit(ctx, panel, can_disconnect));
    #[cfg(not(feature = "rmlui"))]
    let rml_action = None;

    let action = match (rml_action, dialog_assets.get(&ui_resources.dialog_exit)) {
        (None, Some(dialog)) => draw_legacy_exit(
            ctx,
            dialog,
            &mut ui_state_windows.exit_open,
            &mut ui_sound_events,
        ),
        (action, _) => action
            .unwrap_or_else(|| draw_native_exit(ctx, can_disconnect))
            .and_then(|action| action.apply(&mut ui_state_windows, &mut message_box_events)),
    };
    if let Some(action) = action {
        if action.send(connection) {
            ui_state.pending = Some((action, Instant::now()));
            ui_state_windows.exit_open = false;
        } else if matches!(action, DisconnectAction::Quit) && connection.is_none() {
            exit_events.send(AppExit);
        } else {
            show_message(&mut message_box_events, "Not connected to the game server.");
        }
    }
    #[cfg(feature = "rmlui")]
    if let Some(panel) = panel {
        panel.visible = ui_state_windows.exit_open;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "rmlui")]
    #[test]
    fn rml_system_menu_keeps_rosebrowser_actions() {
        use SystemMenuAction::*;

        for id in ["system-menu-character-select", "system-menu-logout"] {
            assert!(SystemMenuAction::from_click(id, false).is_none());
        }
        assert!(matches!(
            SystemMenuAction::from_click("system-menu-character-select", true),
            Some(Disconnect(DisconnectAction::CharacterSelect))
        ));
        assert!(matches!(
            SystemMenuAction::from_click("system-menu-logout", true),
            Some(Disconnect(DisconnectAction::Login))
        ));
        assert!(matches!(
            SystemMenuAction::from_click("system-menu-options", false),
            Some(Options)
        ));
        assert!(matches!(
            SystemMenuAction::from_click("system-menu-support", false),
            Some(Support)
        ));
        assert!(matches!(
            SystemMenuAction::from_click("system-menu-close", false),
            Some(Close)
        ));
        assert!(SystemMenuAction::from_click("system-menu-backdrop", true).is_none());
    }

    #[test]
    fn disconnect_actions_send_the_actual_game_messages() {
        let (client_message_tx, mut client_requests) = tokio::sync::mpsc::unbounded_channel();
        let (_server_message_tx, server_message_rx) = crossbeam_channel::unbounded();
        let connection = GameConnection {
            client_message_tx,
            server_message_rx,
        };

        assert!(DisconnectAction::CharacterSelect.send(Some(&connection)));
        assert!(matches!(
            client_requests.try_recv(),
            Ok(ClientMessage::ReturnToCharacterSelect)
        ));
        assert!(DisconnectAction::Login.send(Some(&connection)));
        assert!(matches!(
            client_requests.try_recv(),
            Ok(ClientMessage::Logout)
        ));
        assert!(!DisconnectAction::Login.send(None));
        drop(client_requests);
        assert!(!DisconnectAction::CharacterSelect.send(Some(&connection)));
    }
}
