use std::mem::take;

use bevy::{
    prelude::Update,
    window::{PrimaryWindow, Window},
};
use bevy_egui::{EguiContext, EguiUserTextures};
use rose_game_common::messages::{
    client::ClientMessage,
    server::{PlayerChatChannel, ServerMessage, StaffRole},
};
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver};

use super::*;
use crate::{
    events::ChatboxEvent, resources::GameConnection, rosebrowser_features::RoseBrowserEvent,
    ui::ui_chatbox_system,
};

struct ChatHost {
    host: Host,
    app: App,
    sent: UnboundedReceiver<ClientMessage>,
}

impl ChatHost {
    fn new(theme: UiTheme) -> Self {
        let mut host = Host::new(&[Kind::Chat, Kind::Skills]);
        host.port.theme = theme;
        host.width = 800.0;
        host.height = 600.0;
        let mut context = EguiContext::default();
        *context.get_mut() = host.ctx.clone();
        let (client_message_tx, sent) = unbounded_channel();
        let mut app = App::new();
        app.add_event::<ChatboxEvent>()
            .add_event::<RoseBrowserEvent>()
            .init_resource::<EguiUserTextures>()
            .insert_resource(Config::default())
            .insert_resource(GameConnection {
                client_message_tx,
                server_message_rx: crossbeam_channel::never(),
            })
            .add_systems(Update, ui_chatbox_system);
        app.world.spawn((Window::default(), PrimaryWindow, context));
        Self { host, app, sent }
    }

    fn frame<const N: usize>(&mut self, events: [egui::Event; N]) {
        let app = &mut self.app;
        let _ = self.host.frame_with_ui(events, |port, windows, _| {
            app.world.insert_resource(take(port));
            app.world.insert_resource(take(windows));
            app.update();
            *port = app.world.remove_resource().unwrap();
            *windows = app.world.remove_resource().unwrap();
        });
    }

    fn click(&mut self, pos: egui::Pos2) {
        self.frame([
            egui::Event::PointerMoved(pos),
            button(pos, true),
            button(pos, false),
        ]);
        self.frame([]);
    }

    fn enter(&mut self) {
        let key = |pressed| egui::Event::Key {
            key: egui::Key::Enter,
            pressed,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        self.frame([key(true)]);
        self.frame([key(false)]);
    }
}

#[test]
fn chat_tab_keeps_its_prefix_and_renders_staff_names_in_both_themes() {
    let _guard = HOST_LOCK.lock().unwrap_or_else(|err| err.into_inner());
    for theme in [UiTheme::Modern, UiTheme::Classic] {
        let mut ui = ChatHost::new(theme);
        ui.app.world.send_event(ChatboxEvent::Say(
            "Rose".into(),
            "Local".into(),
            Some(StaffRole::Admin),
        ));
        ui.app
            .world
            .send_event(RoseBrowserEvent(ServerMessage::PlayerChat {
                channel: PlayerChatChannel::Whisper,
                name: "Taro".into(),
                text: "<hello>".into(),
                staff_role: Some(StaffRole::Support),
            }));
        ui.frame([]);
        let history = ui.host.markup(Kind::Chat, "chat-game");
        assert!(
            history.contains("#c59bff;\">[ADMIN] Rose</span>"),
            "{history}"
        );
        assert!(
            history.contains("#6be6b2;\">[SUPPORT] Taro</span>"),
            "{history}"
        );
        assert!(history.contains("&lt;hello&gt;"), "{history}");
        for (tab, text, expected) in [
            ("chat-tab-party", "Salut", "#Salut"),
            ("chat-tab-clan", "Bonjour", "&Bonjour"),
            ("chat-tab-whisper", "Rose Bonjour", "@Rose Bonjour"),
        ] {
            ui.click(ui.host.rect(Kind::Chat, "chat-tab-all").center());
            if !ui.host.ctx.wants_keyboard_input() {
                ui.enter();
            }
            ui.click(ui.host.rect(Kind::Chat, tab).center());
            if !ui.host.ctx.wants_keyboard_input() {
                ui.enter();
            }
            ui.frame([egui::Event::Text(text.into())]);
            ui.enter();
            let sent = ui.sent.try_recv();
            assert!(
                matches!(&sent, Ok(ClientMessage::Chat { text }) if text == expected),
                "{tab}: {sent:?}"
            );
        }
    }
}

#[test]
fn world_click_keeps_the_chat_editor_focused_like_rosebrowser() {
    let _guard = HOST_LOCK.lock().unwrap_or_else(|err| err.into_inner());
    for theme in [UiTheme::Modern, UiTheme::Classic] {
        let mut ui = ChatHost::new(theme);
        ui.frame([]);
        ui.enter();
        ui.frame([egui::Event::Text("Still ".into())]);
        assert!(ui.host.ctx.wants_keyboard_input());

        let world = ui.host.screen().right_top() + egui::vec2(-40.0, 120.0);
        ui.frame([egui::Event::PointerMoved(world), button(world, true)]);
        ui.frame([button(world, false), egui::Event::Text("typing".into())]);
        assert!(!ui.host.port.pointer_over_ui());
        assert!(ui.host.ctx.wants_keyboard_input(), "{theme:?}");

        // The orbit camera temporarily owns the pointer, not the keyboard.
        ui.host.pointer_available = false;
        ui.frame([egui::Event::Text(" here".into())]);
        assert!(ui.host.port.native_pointer_blocked());
        assert!(ui.host.ctx.wants_keyboard_input(), "{theme:?}");
        ui.host.pointer_available = true;
        ui.enter();
        assert!(
            matches!(ui.sent.try_recv(), Ok(ClientMessage::Chat { text }) if text == "Still typing here")
        );
    }
}

#[test]
fn a_popup_over_the_chat_editor_blocks_click_and_enter_without_losing_the_draft() {
    let _guard = HOST_LOCK.lock().unwrap_or_else(|err| err.into_inner());
    let mut ui = ChatHost::new(UiTheme::Modern);
    ui.frame([]);
    let field = ui.host.rect(Kind::Chat, "chat-input");
    ui.click(field.center());
    ui.frame([egui::Event::Text("Draft".into())]);
    assert!(ui.host.ctx.wants_keyboard_input());

    let skills = ui
        .host
        .runtime
        .documents
        .iter_mut()
        .find(|doc| doc.kind == Kind::Skills)
        .unwrap();
    skills.popup_position.saved = Some(egui::vec2(6.0, 600.0));
    ui.host.port.skills.visible = true;
    ui.frame([]);
    let popup = ui.host.rect(Kind::Skills, "skills-window");
    assert!(popup.contains_rect(field), "{popup:?} must cover {field:?}");
    ui.click(field.center());
    assert!(!ui.host.ctx.wants_keyboard_input());
    ui.enter();
    assert!(ui.sent.try_recv().is_err());

    ui.host.port.skills.visible = false;
    ui.frame([]);
    ui.enter();
    ui.enter();
    assert!(matches!(ui.sent.try_recv(), Ok(ClientMessage::Chat { text }) if text == "Draft"));
}
