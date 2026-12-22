use bevy::{
    app::AppExit,
    prelude::{DetectChanges, EventWriter, Local, Res},
};
use bevy_egui::{egui, EguiContexts};

use crate::{
    events::LoginEvent,
    protocol::parse_https_page,
    resources::{LoginState, ServerConfiguration},
    Config,
};

#[cfg(feature = "rmlui")]
use {
    crate::rmlui::{edit_in_box, Panel, RmlUiPort},
    bevy::prelude::ResMut,
};

use super::ui_message_box_system::modal_message_box_open;

#[derive(Default)]
pub struct UiStateLogin {
    username: String,
    password: String,
    initialized: bool,
    initial_focus_set: bool,
}

pub(super) fn entry_frame() -> egui::Frame {
    egui::Frame::none()
        .fill(egui::Color32::from_rgba_unmultiplied(42, 49, 59, 224))
        .stroke(egui::Stroke::new(1.0_f32, egui::Color32::from_gray(136)))
        .rounding(10.0)
        .inner_margin(12.0)
}

pub(super) fn entry_window(ctx: &egui::Context, title: &'static str) -> egui::Window<'static> {
    let width = ctx.input(|input| (input.screen_rect().width() - 40.0).clamp(96.0, 250.0));
    egui::Window::new(title)
        .frame(entry_frame())
        .default_width(width)
        .min_width(width)
        .resizable(false)
        .collapsible(false)
        .enabled(entry_input_enabled(ctx))
}

pub(super) fn entry_input_enabled(ctx: &egui::Context) -> bool {
    ctx.input(|input| input.raw.focused) && !modal_message_box_open(ctx)
}

pub(super) fn entry_button(label: &str) -> egui::Button {
    egui::Button::new(label).fill(egui::Color32::from_rgb(125, 62, 44))
}

pub(super) fn entry_enter_pressed(ctx: &egui::Context) -> bool {
    ctx.input(|input| {
        input.events.iter().any(|event| {
            matches!(
                event,
                egui::Event::Key {
                    key: egui::Key::Enter,
                    pressed: true,
                    repeat: false,
                    ..
                }
            )
        })
    })
}

fn username_id() -> egui::Id {
    egui::Id::new("rose_login_username")
}

fn password_id() -> egui::Id {
    egui::Id::new("rose_login_password")
}

impl UiStateLogin {
    fn blur(&mut self, ctx: &egui::Context) {
        self.initial_focus_set = false;
        ctx.memory_mut(|memory| {
            memory.surrender_focus(username_id());
            memory.surrender_focus(password_id());
        });
    }

    fn clear_password(&mut self, ctx: &egui::Context) {
        self.password = String::new();
        self.blur(ctx);
        // egui keeps an in-memory undo history even for masked text edits.
        ctx.data_mut(|data| data.remove::<egui::text_edit::TextEditState>(password_id()));
    }

    fn username_editor(&mut self) -> egui::TextEdit<'_> {
        egui::TextEdit::singleline(&mut self.username)
            .id(username_id())
            .hint_text("Account name")
            .desired_width(f32::INFINITY)
    }

    fn password_editor(&mut self) -> egui::TextEdit<'_> {
        egui::TextEdit::singleline(&mut self.password)
            .id(password_id())
            .hint_text("Password")
            .password(true)
            .desired_width(f32::INFINITY)
    }

    fn finish(&mut self, ctx: &egui::Context, submit: bool) -> Option<LoginAction> {
        let account_name = self.username.trim();
        if submit && !account_name.is_empty() && !self.password.is_empty() {
            let event = LoginEvent::Login {
                username: account_name.to_owned(),
                password: std::mem::take(&mut self.password),
            };
            self.clear_password(ctx);
            return Some(LoginAction::Submit(event));
        }
        if submit || !self.initial_focus_set {
            let id = if account_name.is_empty() {
                username_id()
            } else {
                password_id()
            };
            ctx.memory_mut(|memory| memory.request_focus(id));
            self.initial_focus_set = true;
        }
        None
    }
}

fn login_enter_field(ctx: &egui::Context) -> Option<egui::Id> {
    let id = ctx.memory(|memory| memory.focus())?;
    if id != username_id() && id != password_id() {
        return None;
    }
    // Repeats must not drop focus; keep a fresh Enter as the text edit's input
    // boundary so text queued after it isn't applied to the old field.
    ctx.input_mut(|input| {
        input.events.retain(|event| {
            !matches!(
                event,
                egui::Event::Key {
                    key: egui::Key::Enter,
                    pressed: true,
                    repeat: true,
                    ..
                }
            )
        });
    });
    entry_enter_pressed(ctx).then_some(id)
}

fn login_entered(
    ctx: &egui::Context,
    enter_field: Option<egui::Id>,
    username: &egui::Response,
    password: &egui::Response,
) -> bool {
    ctx.memory(|memory| memory.focus().is_none())
        && [username, password]
            .into_iter()
            .any(|field| Some(field.id) == enter_field && field.lost_focus())
}

enum LoginAction {
    Submit(LoginEvent),
    Exit,
}

fn draw_login(
    ctx: &egui::Context,
    state: &mut UiStateLogin,
    website: Option<&url::Url>,
) -> Option<LoginAction> {
    entry_window(ctx, "Login")
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| {
            let enter_field = if ui.is_enabled() {
                login_enter_field(ctx)
            } else {
                // Restore focus to the form when the error box is dismissed.
                state.blur(ctx);
                None
            };
            let username = ui.add(state.username_editor());
            let password = ui.add(state.password_editor());
            let login = ui.add_sized([ui.available_width(), 25.0], entry_button("Login"));

            let exit = ui.vertical_centered(|ui| {
                if let Some(website) = website {
                    ui.hyperlink_to("Create or recover an account ↗", website.as_str())
                        .on_hover_text("Complete email verification and CAPTCHA in RoseBrowser, then sign in here.");
                }
                ui.button("Exit")
            }).inner;

            if !ui.is_enabled() {
                return None;
            }
            if exit.clicked() {
                state.clear_password(ctx);
                return Some(LoginAction::Exit);
            }

            let enter = login_entered(ctx, enter_field, &username, &password);
            state.finish(ctx, login.clicked() || enter)
        })
        .and_then(|response| response.inner.flatten())
}

#[cfg(feature = "rmlui")]
fn draw_rml_login(
    ctx: &egui::Context,
    state: &mut UiStateLogin,
    website: Option<&url::Url>,
    panel: &mut Panel,
    blocked: bool,
) -> Option<LoginAction> {
    let enabled =
        !blocked && entry_input_enabled(ctx) && !ctx.memory(|memory| memory.any_popup_open());
    let was_visible = panel.visible;
    panel.visible = true;
    panel.set_class("login-account-link", "login-hidden", website.is_none());
    let clicks = panel.take_clicks();
    let clicked = |id: &str| was_visible && enabled && clicks.iter().any(|hit| hit == id);

    if clicked("login-exit") {
        state.clear_password(ctx);
        panel.visible = false;
        return Some(LoginAction::Exit);
    }
    if let Some(website) = website.filter(|_| clicked("login-account-link")) {
        ctx.output_mut(|output| output.open_url(website.as_str()));
    }

    let Some((username_rect, password_rect)) = panel
        .rect("login-username")
        .zip(panel.rect("login-password"))
        .filter(|_| was_visible)
    else {
        // Layout boxes are reported by the runtime after the first visible frame.
        state.blur(ctx);
        return None;
    };
    let enter_field = if enabled {
        login_enter_field(ctx)
    } else {
        state.blur(ctx);
        None
    };
    // RmlUi supplies only the boxes and frame chrome. Even masked text stays
    // in the native edits, never in the RmlUi document or presentation state.
    let edit = |id, rect, editor: egui::TextEdit<'_>| {
        edit_in_box(
            ctx,
            id,
            rect,
            enabled,
            editor
                .frame(false)
                .interactive(enabled)
                .font(egui::FontId::proportional(13.0))
                .text_color(egui::Color32::from_gray(247)),
        )
    };
    let username = edit(username_id(), username_rect, state.username_editor());
    let password = edit(password_id(), password_rect, state.password_editor());
    let enter = login_entered(ctx, enter_field, &username, &password);
    let action = enabled
        .then(|| state.finish(ctx, clicked("login-submit") || enter))
        .flatten();
    panel.set_class("login-username", "login-focused", username.has_focus());
    panel.set_class("login-password", "login-focused", password.has_focus());
    if action.is_some() {
        panel.visible = false;
    }
    action
}

pub fn ui_login_system(
    mut ui_state: Local<UiStateLogin>,
    mut egui_context: EguiContexts,
    login_state: Res<LoginState>,
    server_configuration: Res<ServerConfiguration>,
    mut exit_events: EventWriter<AppExit>,
    mut login_events: EventWriter<LoginEvent>,
    config: Res<Config>,
    #[cfg(feature = "rmlui")] mut rml_ui: Option<ResMut<RmlUiPort>>,
) {
    let ctx = egui_context.ctx_mut();
    if login_state.is_changed() {
        ui_state.clear_password(ctx);
    }
    let active = matches!(*login_state, LoginState::Input);
    #[cfg(feature = "rmlui")]
    let blocked = rml_ui
        .as_deref()
        .is_some_and(RmlUiPort::native_pointer_blocked);
    #[cfg(feature = "rmlui")]
    let rml_panel = rml_ui.as_deref_mut().and_then(|port| {
        let panel = &mut port.login;
        if active && panel.ready {
            Some(panel)
        } else {
            panel.visible = false;
            panel.take_clicks();
            None
        }
    });
    if !active {
        return;
    }

    if !ui_state.initialized {
        ui_state.username = server_configuration
            .preset_username
            .clone()
            .unwrap_or_default();
        ui_state.initialized = true;
    }

    let website = config
        .server
        .web_login_url
        .as_deref()
        .and_then(parse_https_page);
    #[cfg(feature = "rmlui")]
    let action = if let Some(panel) = rml_panel {
        draw_rml_login(ctx, &mut ui_state, website.as_ref(), panel, blocked)
    } else {
        draw_login(ctx, &mut ui_state, website.as_ref())
    };
    #[cfg(not(feature = "rmlui"))]
    let action = draw_login(ctx, &mut ui_state, website.as_ref());
    match action {
        Some(LoginAction::Submit(event)) => login_events.send(event),
        Some(LoginAction::Exit) => exit_events.send(AppExit),
        None => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(
        ctx: &egui::Context,
        state: &mut UiStateLogin,
        events: Vec<egui::Event>,
    ) -> (Option<LoginAction>, String) {
        let mut action = None;
        let output = ctx.run(
            egui::RawInput {
                events,
                ..Default::default()
            },
            |ctx| action = draw_login(ctx, state, None),
        );
        (action, output.platform_output.copied_text)
    }

    fn enter(pressed: bool) -> egui::Event {
        egui::Event::Key {
            key: egui::Key::Enter,
            pressed,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }
    }

    #[test]
    fn entry_login_focus_enter_and_password_cleanup() {
        let ctx = egui::Context::default();
        let mut state = UiStateLogin::default();
        frame(&ctx, &mut state, vec![]);
        frame(&ctx, &mut state, vec![]);
        assert!(ctx.memory(|memory| memory.has_focus(username_id())));

        let (action, _) = frame(
            &ctx,
            &mut state,
            vec![
                egui::Event::Text(" Player ".into()),
                enter(true),
                egui::Event::Text("not part of the account name".into()),
            ],
        );
        assert!(action.is_none());
        assert!(ctx.memory(|memory| memory.has_focus(password_id())));

        let (action, copied) = frame(
            &ctx,
            &mut state,
            vec![
                egui::Event::Text(" demo password ".into()),
                egui::Event::Copy,
                enter(true), // Held since the previous frame: egui marks this as a repeat.
            ],
        );
        assert!(copied.is_empty());
        assert!(action.is_none());
        assert!(ctx.memory(|memory| memory.has_focus(password_id())));
        let (action, _) = frame(&ctx, &mut state, vec![enter(false), enter(true)]);
        let Some(LoginAction::Submit(LoginEvent::Login { username, password })) = action else {
            panic!("Enter should submit the login form");
        };
        assert_eq!(username, "Player");
        assert_eq!(password, " demo password ");
        assert!(state.password.is_empty());
        assert!(egui::text_edit::TextEditState::load(&ctx, password_id()).is_none());
        assert!(frame(&ctx, &mut state, vec![enter(false), enter(true)])
            .0
            .is_none());
    }

    #[test]
    fn entry_login_does_not_submit_on_enter_without_an_editor_focused() {
        let ctx = egui::Context::default();
        let mut state = UiStateLogin {
            username: "Player".into(),
            ..Default::default()
        };
        frame(&ctx, &mut state, vec![]);
        frame(&ctx, &mut state, vec![]);
        assert!(ctx.memory(|memory| memory.has_focus(password_id())));
        frame(&ctx, &mut state, vec![egui::Event::Text("demo".into())]);
        ctx.memory_mut(|memory| memory.surrender_focus(password_id()));
        assert!(frame(&ctx, &mut state, vec![enter(true)]).0.is_none());
        assert_eq!(state.password, "demo");
    }
}
