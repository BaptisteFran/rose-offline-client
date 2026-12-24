use bevy::prelude::{Commands, Events, Local, Res, ResMut, State};
use bevy_egui::{egui, EguiContexts};
use rose_game_common::messages::client::ClientMessage;
use tokio::sync::mpsc::WeakUnboundedSender;

use crate::events::MessageBoxEvent;
use crate::resources::{AppState, WorldConnection};
#[cfg(feature = "rmlui")]
use crate::rmlui::RmlUiPort;

use super::ui_login_system::{entry_button, entry_frame};

mod patch_notice;

type MessageAction = Box<dyn FnOnce(&mut Commands) + Send + Sync>;

struct ActiveMessageBox {
    id: egui::Id,
    message: String,
    modal: bool,
    needs_focus: bool,
    ok: Option<MessageAction>,
    cancel: Option<MessageAction>,
    patch_version: Option<&'static str>,
}

#[derive(Default)]
pub struct UiStateMessageBox {
    active: Vec<ActiveMessageBox>,
    next_id: u64,
    patch_notice_connection: Option<WeakUnboundedSender<ClientMessage>>,
    #[cfg(feature = "rmlui")]
    rml_focus_ok: bool,
}

impl UiStateMessageBox {
    fn sync_patch_notice(&mut self, in_game: bool, world: Option<&WorldConnection>) {
        let connection = world
            .map(|world| &world.client_message_tx)
            .filter(|connection| !connection.is_closed());
        if !in_game || connection.is_none() {
            self.active
                .retain(|message| message.patch_version.is_none());
        }
        let Some(connection) = connection else {
            self.patch_notice_connection = None;
            return;
        };
        let shown = self
            .patch_notice_connection
            .as_ref()
            .and_then(WeakUnboundedSender::upgrade)
            .is_some_and(|seen| seen.same_channel(connection));
        if !in_game || shown {
            return;
        }

        self.patch_notice_connection = Some(connection.downgrade());
        let Some((version, notes)) = patch_notice::latest() else {
            return;
        };
        if patch_notice::dismissed(version) {
            return;
        }
        self.active.push(ActiveMessageBox {
            id: egui::Id::new("rose_patch_notice"),
            message: format!("Notice\nPatch notes · Version {version}\n\n{notes}"),
            modal: true,
            needs_focus: true,
            ok: None,
            cancel: None,
            patch_version: Some(version),
        });
    }
}

fn modal_id() -> egui::Id {
    egui::Id::new("rose_message_box_modal")
}

pub(super) fn modal_message_box_open(ctx: &egui::Context) -> bool {
    ctx.data(|data| data.get_temp(modal_id()).unwrap_or(false))
}

impl ActiveMessageBox {
    fn has_ok(&self) -> bool {
        self.cancel.is_none() || self.ok.is_some()
    }

    fn has_cancel(&self) -> bool {
        self.cancel.is_some() || self.patch_version.is_some()
    }

    fn ok_label(&self) -> &'static str {
        if self.patch_version.is_some() {
            "Close"
        } else {
            "OK"
        }
    }

    fn cancel_label(&self) -> &'static str {
        if self.patch_version.is_some() {
            "Don’t show again for this update"
        } else {
            "Cancel"
        }
    }

    // Some(true) accepts the message; Some(false) cancels it.
    fn show(&mut self, ctx: &egui::Context, offset: f32) -> Option<bool> {
        let max_width = if self.patch_version.is_some() {
            560.0
        } else {
            310.0
        };
        let width = ctx.input(|input| (input.screen_rect().width() - 40.0).clamp(96.0, max_width));
        let escape = self.patch_version.is_some()
            && ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
        if escape {
            return Some(true);
        }
        egui::Area::new(self.id)
            .anchor(egui::Align2::CENTER_CENTER, [offset, offset])
            .order(egui::Order::Foreground)
            .show(ctx, |ui| {
                entry_frame()
                    .show(ui, |ui| {
                        ui.set_width(width);
                        egui::ScrollArea::vertical()
                            .max_height(ui.ctx().input(|input| input.screen_rect().height() * 0.5))
                            .show(ui, |ui| ui.label(&self.message));
                        ui.separator();

                        ui.horizontal_wrapped(|ui| {
                            let ok = self.has_ok().then(|| ui.add(entry_button(self.ok_label())));
                            let cancel = self.has_cancel().then(|| ui.button(self.cancel_label()));

                            if self.modal && self.needs_focus && ui.is_enabled() {
                                let button = if self.patch_version.is_some() {
                                    ok.as_ref()
                                } else {
                                    cancel.as_ref().or(ok.as_ref())
                                };
                                if let Some(button) = button {
                                    button.request_focus();
                                }
                                self.needs_focus = false;
                            }

                            if ok.is_some_and(|button| button.clicked()) {
                                Some(true)
                            } else if cancel.is_some_and(|button| button.clicked()) {
                                Some(false)
                            } else {
                                None
                            }
                        })
                        .inner
                    })
                    .inner
            })
            .inner
    }

    fn close(self, accepted: bool, commands: &mut Commands) {
        if let Some(version) = self.patch_version {
            if !accepted {
                patch_notice::dismiss(version);
            }
            return;
        }
        if let Some(action) = if accepted { self.ok } else { self.cancel } {
            action(commands);
        }
    }
}

#[cfg(feature = "rmlui")]
fn rml_modal_action(
    ctx: &egui::Context,
    message: &ActiveMessageBox,
    clicks: &[String],
    focus_ok: &mut bool,
) -> Option<bool> {
    if !ctx.input(|input| input.raw.focused) {
        return None;
    }
    let (tab, activate, escape) = ctx.input_mut(|input| {
        let tab = input.consume_key(egui::Modifiers::NONE, egui::Key::Tab);
        let activate = input.consume_key(egui::Modifiers::NONE, egui::Key::Enter)
            | input.consume_key(egui::Modifiers::NONE, egui::Key::Space);
        let escape = message.patch_version.is_some()
            && input.consume_key(egui::Modifiers::NONE, egui::Key::Escape);
        (tab, activate, escape)
    });
    if escape {
        return Some(true);
    }
    if tab && message.has_ok() && message.has_cancel() {
        *focus_ok = !*focus_ok;
    }
    clicks
        .iter()
        .find_map(|id| match id.as_str() {
            "message-box-ok" if message.has_ok() => Some(true),
            "message-box-cancel" if message.has_cancel() => Some(false),
            _ => None,
        })
        .or_else(|| activate.then_some(*focus_ok))
}

#[cfg(feature = "rmlui")]
fn show_rml_modal(
    ctx: &egui::Context,
    state: &mut UiStateMessageBox,
    port: &mut RmlUiPort,
    index: usize,
    commands: &mut Commands,
) {
    let message = &state.active[index];
    let clicks = port.message_box.take_clicks();
    if port.message_box_id == Some(message.id) {
        if let Some(accepted) = rml_modal_action(ctx, message, &clicks, &mut state.rml_focus_ok) {
            state.active.remove(index).close(accepted, commands);
        }
    }

    let message = state.active.iter().rfind(|message| message.modal);
    port.message_box.visible = message.is_some();
    ctx.data_mut(|data| data.insert_temp(modal_id(), port.message_box.visible));
    let Some(message) = message else {
        port.message_box_id = None;
        return;
    };
    if port.message_box_id != Some(message.id) {
        // Match the native dialog's safe initial focus: Enter cancels a confirmation.
        ctx.memory_mut(|memory| memory.stop_text_input());
        state.rml_focus_ok = message.cancel.is_none();
    }
    port.message_box_id = Some(message.id);
    port.message_box
        .set_text("message-box-message", &message.message);
    port.message_box.set_class(
        "message-box-window",
        "message-box-notice",
        message.patch_version.is_some(),
    );
    for (id, label, shown, focused) in [
        (
            "message-box-ok",
            message.ok_label(),
            message.has_ok(),
            state.rml_focus_ok,
        ),
        (
            "message-box-cancel",
            message.cancel_label(),
            message.has_cancel(),
            !state.rml_focus_ok,
        ),
    ] {
        port.message_box.set_text(format!("{id}-label"), label);
        port.message_box.set_class(id, "message-box-hidden", !shown);
        port.message_box
            .set_class(id, "message-box-focused", focused);
    }
}

pub fn ui_message_box_system(
    mut commands: Commands,
    mut ui_state: Local<UiStateMessageBox>,
    mut egui_context: EguiContexts,
    mut message_box_events: ResMut<Events<MessageBoxEvent>>,
    scene: Option<Res<State<AppState>>>,
    world: Option<Res<WorldConnection>>,
    #[cfg(feature = "rmlui")] mut port: Option<ResMut<RmlUiPort>>,
) {
    let had_patch = ui_state
        .active
        .iter()
        .any(|message| message.patch_version.is_some());
    let in_game = scene
        .as_ref()
        .is_some_and(|scene| *scene.get() == AppState::Game);
    ui_state.sync_patch_notice(in_game, world.as_deref());
    for event in message_box_events.drain() {
        let MessageBoxEvent::Show {
            message,
            modal,
            ok,
            cancel,
        } = event;
        let id = egui::Id::new(("rose_message_box", ui_state.next_id));
        ui_state.next_id += 1;
        ui_state.active.push(ActiveMessageBox {
            id,
            message,
            modal,
            needs_focus: true,
            ok,
            cancel,
            patch_version: None,
        });
    }

    let modal = ui_state.active.iter().rposition(|message| message.modal);
    #[cfg(feature = "rmlui")]
    if let Some(port) = port.as_deref_mut().filter(|port| port.message_box.ready) {
        if let Some(index) = modal {
            show_rml_modal(
                egui_context.ctx_mut(),
                &mut ui_state,
                port,
                index,
                &mut commands,
            );
            return;
        }
        port.message_box_id = None;
        port.message_box.visible = false;
        port.message_box.take_clicks();
    }
    if ui_state.active.is_empty() {
        if had_patch {
            egui_context
                .ctx_mut()
                .data_mut(|data| data.insert_temp(modal_id(), false));
        }
        return;
    }

    let ctx = egui_context.ctx_mut();
    if let Some(index) = modal {
        let screen = ctx.input(|input| input.screen_rect());
        let backdrop = egui::Area::new(modal_id())
            .fixed_pos(screen.min)
            .movable(false)
            .show(ctx, |ui| {
                let (rect, _) =
                    ui.allocate_exact_size(screen.size(), egui::Sense::click_and_drag());
                ui.painter()
                    .rect_filled(rect, 0.0, egui::Color32::from_black_alpha(144));
            });
        ctx.move_to_top(backdrop.response.layer_id);

        let message = &mut ui_state.active[index];
        if let Some(accepted) = message.show(ctx, 0.0) {
            ui_state.active.remove(index).close(accepted, &mut commands);
            // Focus the previous modal again if it was covered by this one.
            if let Some(previous) = ui_state.active.iter_mut().rfind(|message| message.modal) {
                previous.needs_focus = true;
            }
        }
    } else {
        let mut index = 0;
        while index < ui_state.active.len() {
            if let Some(accepted) = ui_state.active[index].show(ctx, (index % 5) as f32 * 20.0) {
                ui_state.active.remove(index).close(accepted, &mut commands);
            } else {
                index += 1;
            }
        }
    }

    let modal = ui_state.active.iter().any(|message| message.modal);
    ctx.data_mut(|data| data.insert_temp(modal_id(), modal));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "rmlui")]
    #[test]
    fn rml_confirmation_keeps_cancel_as_the_default_and_runs_one_callback() {
        use bevy::prelude::{App, Resource, Update};
        use bevy::window::{PrimaryWindow, Window};
        use bevy_egui::{EguiContext, EguiUserTextures};

        #[derive(Resource, Debug, PartialEq, Eq)]
        struct Answer(bool);

        let mut app = App::new();
        let mut port = RmlUiPort::default();
        port.message_box.ready = true;
        app.insert_resource(port)
            .init_resource::<EguiUserTextures>()
            .add_event::<MessageBoxEvent>()
            .add_systems(Update, ui_message_box_system);
        let mut egui_context = EguiContext::default();
        let ctx = egui_context.get_mut().clone();
        app.world
            .spawn((egui_context, Window::default(), PrimaryWindow));
        app.world.send_event(MessageBoxEvent::Show {
            message: "Learn Phantom Sword for 20 SP?".into(),
            modal: true,
            ok: Some(Box::new(|commands| commands.insert_resource(Answer(true)))),
            cancel: Some(Box::new(|commands| commands.insert_resource(Answer(false)))),
        });
        let _ = ctx.run(egui::RawInput::default(), |_| app.update());
        assert!(app.world.resource::<RmlUiPort>().message_box.visible);
        assert!(modal_message_box_open(&ctx));
        assert!(app.world.get_resource::<Answer>().is_none());
        let _ = ctx.run(
            egui::RawInput {
                events: vec![egui::Event::Key {
                    key: egui::Key::Enter,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }],
                ..Default::default()
            },
            |_| app.update(),
        );
        assert_eq!(app.world.get_resource::<Answer>(), Some(&Answer(false)));
        assert!(!app.world.resource::<RmlUiPort>().message_box.visible);
        assert!(!modal_message_box_open(&ctx));
    }

    #[test]
    fn entry_message_box_can_be_acknowledged_without_assets() {
        let ctx = egui::Context::default();
        let mut message = ActiveMessageBox {
            id: egui::Id::new("test_message"),
            message: "Could not connect.".into(),
            modal: true,
            needs_focus: true,
            ok: None,
            cancel: None,
            patch_version: None,
        };
        let mut action = None;
        for events in [
            vec![],
            vec![],
            vec![egui::Event::Key {
                key: egui::Key::Enter,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
        ] {
            let _ = ctx.run(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ctx| {
                    action = message.show(ctx, 0.0);
                },
            );
        }
        assert_eq!(action, Some(true));
    }

    #[test]
    fn patch_notice_escape_is_consumed_and_defaults_to_close() {
        let ctx = egui::Context::default();
        let mut message = ActiveMessageBox {
            id: egui::Id::new("test_notice"),
            message: "Patch notes".into(),
            modal: true,
            needs_focus: true,
            ok: None,
            cancel: None,
            patch_version: Some("test-version"),
        };
        let _ = ctx.run(
            egui::RawInput {
                events: vec![egui::Event::Key {
                    key: egui::Key::Escape,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }],
                ..Default::default()
            },
            |ctx| {
                assert_eq!(message.show(ctx, 0.0), Some(true));
                assert!(!ctx.input(|input| input.key_pressed(egui::Key::Escape)));
            },
        );
    }
}
