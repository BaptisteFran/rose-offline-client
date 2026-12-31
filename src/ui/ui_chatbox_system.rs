use std::{collections::VecDeque, fmt::Write, ops::Range};

use bevy::prelude::{EventReader, Local, Res, ResMut};
use bevy_egui::{egui, EguiContexts};
use rose_game_common::messages::{
    client::ClientMessage,
    server::{PlayerChatChannel, ServerMessage, StaffRole},
};
use tokio::sync::mpsc::{UnboundedSender, WeakUnboundedSender};

use crate::{
    components::StaffBadge,
    events::ChatboxEvent,
    resources::GameConnection,
    rmlui::{push_escaped_text, Panel, RmlUiPort},
    rosebrowser_features::{admin::SUPPORT_ROSTER_SENDER, RoseBrowserEvent},
    ui::{rose_style, UiStateWindows},
    Config,
};

use super::ui_drag_and_drop_system::ui_modal_open;

const MAX_LOG_LINES: usize = 100;
const MAX_DISPLAY_CHARS: usize = 300;
const MAX_CHAT_CHARS: usize = 256;
const MAX_DISCORD_CHARS: usize = 240;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Kind {
    Say,
    Shout,
    Whisper,
    Party,
    Clan,
    World,
    Discord,
    Announce,
    System,
    Quest,
}

const TABS: [(&str, &str, Option<Kind>, &str); 5] = [
    ("chat-tab-all", "All", None, ""),
    ("chat-tab-clan", "Clan", Some(Kind::Clan), "&"),
    ("chat-tab-party", "Party", Some(Kind::Party), "#"),
    ("chat-tab-whisper", "Whisper", Some(Kind::Whisper), "@"),
    ("chat-tab-discord", "Discord", Some(Kind::Discord), ""),
];

impl Kind {
    fn color(self) -> egui::Color32 {
        let (r, g, b) = match self {
            Self::Say => (255, 255, 255),
            Self::Shout | Self::World => (189, 250, 255),
            Self::Whisper => (201, 255, 144),
            Self::Party => (255, 237, 140),
            Self::Clan => (255, 228, 122),
            Self::Discord => (188, 195, 255),
            Self::Announce => (255, 188, 172),
            Self::System => (255, 224, 229),
            Self::Quest => (151, 221, 241),
        };
        egui::Color32::from_rgb(r, g, b)
    }

    fn rml_class(self) -> &'static str {
        match self {
            Self::Say => "chat-say",
            Self::Shout => "chat-shout",
            Self::Whisper => "chat-whisper",
            Self::Party => "chat-party",
            Self::Clan => "chat-clan",
            Self::World => "chat-world",
            Self::Discord => "chat-discord",
            Self::Announce => "chat-announce",
            Self::System => "chat-system",
            Self::Quest => "chat-quest",
        }
    }

    fn tag(self) -> &'static str {
        match self {
            Self::Shout => "[Shout] ",
            Self::World => "[World] ",
            Self::Discord => "[Discord] ",
            Self::Whisper => "From ",
            _ => "",
        }
    }
}

struct Line {
    kind: Kind,
    time: String,
    text: String,
    staff_name: Option<(StaffBadge, Range<usize>)>,
}

impl Line {
    fn parts(&self) -> impl Iterator<Item = (&str, Option<StaffBadge>)> {
        let parts = match &self.staff_name {
            Some((badge, range)) => [
                (&self.text[..range.start], None),
                (&self.text[range.clone()], Some(*badge)),
                (&self.text[range.end..], None),
            ],
            None => [(self.text.as_str(), None), ("", None), ("", None)],
        };
        parts.into_iter().filter(|(text, _)| !text.is_empty())
    }
}

#[derive(Default)]
struct RmlChatSync {
    initialized: bool,
    system_dirty: bool,
    game_dirty: bool,
    filter: Option<Kind>,
    feedback: Option<&'static str>,
}

#[derive(Default)]
pub struct UiStateChatbox {
    connection: Option<WeakUnboundedSender<ClientMessage>>,
    filter: Option<Kind>,
    draft: String,
    game: VecDeque<Line>,
    system: VecDeque<Line>,
    feedback: Option<&'static str>,
    blur_next_frame: bool,
    rml: RmlChatSync,
}

impl UiStateChatbox {
    fn set_connection(&mut self, tx: Option<&UnboundedSender<ClientMessage>>) -> bool {
        let previous = self
            .connection
            .as_ref()
            .and_then(WeakUnboundedSender::upgrade);
        let unchanged = match (previous.as_ref(), tx) {
            (Some(previous), Some(tx)) => previous.same_channel(tx),
            (None, None) => self.connection.is_none(),
            _ => false,
        };
        if !unchanged {
            *self = Self {
                connection: tx.map(UnboundedSender::downgrade),
                ..Self::default()
            };
        }
        !unchanged
    }

    fn push(&mut self, kind: Kind, text: String) {
        self.push_line(kind, text, None);
    }

    fn push_line(
        &mut self,
        kind: Kind,
        mut text: String,
        mut staff_name: Option<(StaffBadge, Range<usize>)>,
    ) {
        if let Some((end, _)) = text.char_indices().nth(MAX_DISPLAY_CHARS) {
            text.truncate(end);
            text.push_str("...");
            if let Some((_, range)) = &mut staff_name {
                range.end = range.end.min(end);
            }
        }
        let log = match kind {
            Kind::Announce | Kind::System | Kind::Quest => {
                self.rml.system_dirty = true;
                &mut self.system
            }
            _ => {
                self.rml.game_dirty = true;
                &mut self.game
            }
        };
        if log.len() == MAX_LOG_LINES {
            log.pop_front();
        }
        log.push_back(Line {
            kind,
            time: chrono::Local::now().format("%H:%M:%S").to_string(),
            text,
            staff_name,
        });
    }

    fn named(&mut self, kind: Kind, name: &str, text: &str, role: Option<StaffRole>) {
        let tag = kind.tag();
        let badge = role.map(StaffBadge);
        let prefix = badge.map(StaffBadge::prefix).unwrap_or_default();
        let staff_name =
            badge.map(|badge| (badge, tag.len()..tag.len() + prefix.len() + name.len()));
        self.push_line(kind, format!("{tag}{prefix}{name}> {text}"), staff_name);
    }

    fn receive_chat(&mut self, event: &ChatboxEvent) {
        match event {
            ChatboxEvent::Say(name, text, role) => self.named(Kind::Say, name, text, *role),
            ChatboxEvent::Shout(name, text) => self.named(Kind::Shout, name, text, None),
            ChatboxEvent::Whisper(from, _) if from == SUPPORT_ROSTER_SENDER => {}
            ChatboxEvent::Whisper(from, text) => self.named(Kind::Whisper, from, text, None),
            ChatboxEvent::Announce(Some(name), text) => {
                self.named(Kind::Announce, name, text, None)
            }
            ChatboxEvent::Announce(None, text) => self.push(Kind::Announce, text.clone()),
            ChatboxEvent::System(text) => self.push(Kind::System, text.clone()),
            ChatboxEvent::Quest(text) => self.push(Kind::Quest, text.clone()),
        }
    }

    fn receive_social(&mut self, message: &ServerMessage) {
        match message {
            ServerMessage::PlayerChat {
                channel,
                name,
                text,
                staff_role,
            } => {
                let kind = match channel {
                    PlayerChatChannel::Party => Kind::Party,
                    PlayerChatChannel::Clan => Kind::Clan,
                    PlayerChatChannel::WorldShout => Kind::World,
                    PlayerChatChannel::Whisper => Kind::Whisper,
                    PlayerChatChannel::Shout => Kind::Shout,
                };
                self.named(kind, name, text, *staff_role);
            }
            ServerMessage::DiscordChat { name, text } if !name.is_empty() && !text.is_empty() => {
                self.named(Kind::Discord, name, text, None);
            }
            _ => {}
        }
    }

    fn visible_game_lines(&self) -> impl Iterator<Item = &Line> {
        self.game.iter().filter(|line| match self.filter {
            Some(kind) => line.kind == kind,
            None => line.kind != Kind::Discord,
        })
    }

    fn select_tab(
        &mut self,
        filter: Option<Kind>,
        prefix: &str,
        ctx: &egui::Context,
        input_id: egui::Id,
    ) {
        if self.filter != filter {
            self.filter = filter;
            self.draft = prefix.into();
            self.feedback = None;
            // Don't reuse a cursor positioned before the new channel prefix.
            egui::text_edit::TextEditState::default().store(ctx, input_id);
        }
    }

    fn text_edit(&mut self, id: egui::Id) -> egui::TextEdit<'_> {
        let hint = if self.filter == Some(Kind::Discord) {
            "Message to Discord #general"
        } else {
            "Say ( ! shout, @name whisper, # party, & clan )"
        };
        egui::TextEdit::singleline(&mut self.draft)
            .id(id)
            .lock_focus(true)
            .hint_text(hint)
    }

    fn sync_rml(&mut self, panel: &mut Panel) {
        let first = !self.rml.initialized;
        let filter_changed = first || self.rml.filter != self.filter;
        if first || self.rml.system_dirty {
            panel.set_markup_follow_end("chat-system", rml_log(self.system.iter()));
        }
        if filter_changed || self.rml.game_dirty {
            panel.set_markup_follow_end("chat-game", rml_log(self.visible_game_lines()));
        }
        if filter_changed {
            for (id, _, kind, _) in TABS {
                panel.set_class(id, "chat-selected", self.filter == kind);
            }
        }
        if first || self.rml.feedback != self.feedback {
            panel.set_text("chat-feedback", self.feedback.unwrap_or_default());
        }
        self.rml = RmlChatSync {
            initialized: true,
            filter: self.filter,
            feedback: self.feedback,
            ..Default::default()
        };
    }

    fn submit(&mut self, tx: Option<&UnboundedSender<ClientMessage>>) -> SubmitResult {
        self.feedback = None;
        let Submission {
            message,
            reset,
            whisper,
        } = match prepare_chat(&self.draft, self.filter) {
            Ok(Some(submission)) => submission,
            Ok(None) => return SubmitResult::Empty,
            Err(error) => {
                self.feedback = Some(error);
                return SubmitResult::Rejected;
            }
        };
        if !tx.is_some_and(|tx| tx.send(message).is_ok()) {
            self.feedback = Some("Not connected to the game server.");
            return SubmitResult::Rejected;
        }
        let echo = whisper.map(|(to, text)| format!("To {to}> {text}"));
        self.draft = reset.to_owned();
        if let Some(echo) = echo {
            self.push(Kind::Whisper, echo);
        }
        SubmitResult::Sent
    }

    fn submit_and_update_focus(
        &mut self,
        tx: Option<&UnboundedSender<ClientMessage>>,
        enter_mode: bool,
        send_button: bool,
        input: Option<&egui::Response>,
    ) {
        match self.submit(tx) {
            // Keep the rest of the submission frame captured so a game
            // shortcut pressed while typing cannot also activate a slot.
            SubmitResult::Sent if enter_mode => self.blur_next_frame = true,
            SubmitResult::Empty if self.draft.is_empty() && !enter_mode && !send_button => {
                self.blur_next_frame = true;
            }
            SubmitResult::Empty => {}
            SubmitResult::Sent | SubmitResult::Rejected => {
                if let Some(input) = input {
                    input.request_focus();
                }
            }
        }
    }
}

enum SubmitResult {
    Empty,
    Sent,
    Rejected,
}

fn rml_log<'a>(lines: impl Iterator<Item = &'a Line>) -> String {
    let mut markup = String::new();
    for line in lines {
        markup.push_str("<div class=\"");
        markup.push_str(line.kind.rml_class());
        markup.push_str("\"><span class=\"chat-time\">[");
        push_escaped_text(&mut markup, &line.time);
        markup.push_str("]</span> ");
        for (text, badge) in line.parts() {
            if let Some(badge) = badge {
                let [r, g, b] = badge.rgb();
                write!(markup, "<span style=\"color: #{r:02x}{g:02x}{b:02x}\">").unwrap();
            }
            // The markup bridge rejects embedded NULs even in escaped text.
            for (index, part) in text.split('\0').enumerate() {
                if index != 0 {
                    markup.push('\u{fffd}');
                }
                push_escaped_text(&mut markup, part);
            }
            if badge.is_some() {
                markup.push_str("</span>");
            }
        }
        markup.push_str("</div>");
    }
    markup
}

struct Submission<'a> {
    message: ClientMessage,
    reset: &'a str,
    whisper: Option<(&'a str, &'a str)>,
}

fn prepare_chat(draft: &str, filter: Option<Kind>) -> Result<Option<Submission<'_>>, &'static str> {
    if draft.chars().any(char::is_control) {
        return Err("Chat messages must be on one line, without control characters.");
    }
    if draft.trim().is_empty() {
        return Ok(None);
    }
    if filter == Some(Kind::Discord) && !draft.starts_with('/') {
        let text = draft.trim();
        if text.chars().count() > MAX_DISCORD_CHARS {
            return Err("Discord messages are limited to 240 characters.");
        }
        return Ok(Some(Submission {
            message: ClientMessage::DiscordChat { text: text.into() },
            reset: "",
            whisper: None,
        }));
    }
    if let Some(command) = draft.strip_prefix('/') {
        let mut words = command.split_whitespace();
        if (words.next(), words.next(), words.next()) == (Some("discord"), Some("link"), None) {
            return Err("Discord account linking is not available in this client.");
        }
        if command.eq_ignore_ascii_case("fps") {
            return Err("The /fps overlay is not available in this client.");
        }
    }
    if draft.chars().count() > MAX_CHAT_CHARS {
        return Err("Game chat messages are limited to 256 characters.");
    }

    // The local game server parses these prefixes on the standard Chat packet (0x783).
    let (reset, whisper) = match draft.as_bytes()[0] {
        b'@' if draft[1..].trim().is_empty() => return Ok(None),
        b'@' => {
            let (to, text) = draft[1..]
                .split_once(' ')
                .filter(|(to, _)| !to.is_empty())
                .ok_or("Use @name followed by a space and your message.")?;
            if text.trim().is_empty() {
                return Ok(None);
            }
            (&draft[..to.len() + 2], Some((to, text)))
        }
        b'!' | b'#' | b'&' => {
            if draft[1..].trim().is_empty() {
                return Ok(None);
            }
            (&draft[..1], None)
        }
        b'$' => return Err("Trade chat ($) is not supported by this server protocol."),
        b'~' => return Err("Alliance chat (~) is not supported by this server protocol."),
        _ => ("", None),
    };
    Ok(Some(Submission {
        message: ClientMessage::Chat { text: draft.into() },
        reset,
        whisper,
    }))
}

#[derive(PartialEq, Eq)]
enum EnterAction {
    Focus,
    Submit,
}

fn chat_input_id() -> egui::Id {
    egui::Id::new("rose_chat_input")
}

fn rml_chat_input_id() -> egui::Id {
    egui::Id::new("rmlui-chat-editor")
}

pub(crate) fn is_chat_input(id: egui::Id) -> bool {
    id == chat_input_id() || id == rml_chat_input_id()
}

fn add_chat_editor(
    ui: &mut egui::Ui,
    editor: egui::TextEdit<'_>,
    id: egui::Id,
    pointer_enabled: bool,
    pointer_over_rml: bool,
) -> egui::Response {
    let ctx = ui.ctx().clone();
    let world_click = !pointer_over_rml
        && ctx.memory(|memory| memory.has_focus(id))
        && ctx.input(|input| input.pointer.any_click())
        && !ctx.is_pointer_over_area()
        && !ctx.wants_pointer_input();
    if pointer_enabled && !world_click {
        return ui.add(editor);
    }

    // Like preventDefault on the web canvas: egui must not blur the editor
    // (or discard text in this frame), but the world still gets the click.
    let pointer = ctx.input_mut(|input| std::mem::take(&mut input.pointer));
    let response = ui.add(editor);
    ctx.input_mut(|input| input.pointer = pointer);
    response
}

fn take_enter(ctx: &egui::Context, input_id: egui::Id, allow_focus: bool) -> Option<EnterAction> {
    let editing = ctx.memory(|memory| memory.has_focus(input_id));
    if !editing && (!allow_focus || ctx.wants_keyboard_input()) {
        return None;
    }
    let fresh = ctx.input_mut(|input| {
        if !input.raw.focused {
            return false;
        }
        let mut fresh = false;
        // Single-line TextEdit otherwise drops focus on Enter, including repeats.
        input.events.retain(|event| match event {
            egui::Event::Key {
                key: egui::Key::Enter,
                pressed: true,
                repeat,
                modifiers,
            } if editing || modifiers.is_none() => {
                fresh |= !repeat && modifiers.is_none();
                false
            }
            _ => true,
        });
        fresh
    });
    fresh.then_some(if editing {
        EnterAction::Submit
    } else {
        EnterAction::Focus
    })
}

fn show_log<'a>(
    ui: &mut egui::Ui,
    id: impl std::hash::Hash,
    height: f32,
    lines: impl Iterator<Item = &'a Line>,
) {
    egui::ScrollArea::vertical()
        .id_source(id)
        .max_height(height)
        .auto_shrink([false; 2])
        .stick_to_bottom(true)
        .show(ui, |ui| {
            for line in lines {
                let mut job = egui::text::LayoutJob::default();
                job.append(
                    &format!("[{}] ", line.time),
                    0.0,
                    egui::TextFormat {
                        color: egui::Color32::GRAY,
                        ..Default::default()
                    },
                );
                for (text, badge) in line.parts() {
                    let color = badge.map_or_else(
                        || line.kind.color(),
                        |badge| {
                            let [r, g, b] = badge.rgb();
                            egui::Color32::from_rgb(r, g, b)
                        },
                    );
                    job.append(
                        text,
                        0.0,
                        egui::TextFormat {
                            color,
                            ..Default::default()
                        },
                    );
                }
                ui.label(job);
            }
        });
}

fn draw_chatbox(
    ctx: &egui::Context,
    state: &mut UiStateChatbox,
    windows: &mut UiStateWindows,
    tx: Option<&UnboundedSender<ClientMessage>>,
    enter_mode: bool,
) {
    let input_id = chat_input_id();
    if std::mem::take(&mut state.blur_next_frame) || windows.chat_hidden {
        ctx.memory_mut(|memory| memory.surrender_focus(input_id));
    }
    let enter = take_enter(
        ctx,
        input_id,
        !ui_modal_open(ctx, windows) && !ctx.memory(|memory| memory.any_popup_open()),
    );
    if enter == Some(EnterAction::Focus) {
        windows.chat_hidden = false;
        ctx.memory_mut(|memory| memory.request_focus(input_id));
    } else if windows.chat_hidden {
        return;
    }

    let screen = ctx.screen_rect();
    let width = (screen.width() - 24.0).clamp(124.0, 420.0);
    let height = (screen.height() * 0.20).clamp(52.0, 148.0);
    let window = egui::Window::new("Chat")
        .id(egui::Id::new("rose_chatbox"))
        .anchor(
            egui::Align2::LEFT_BOTTOM,
            [8.0, -(screen.height() * 0.22).min(128.0)],
        )
        .frame(rose_style::panel())
        .title_bar(false)
        .resizable(false)
        .default_width(width)
        .show(ctx, |ui| {
            ui.set_width(width);
            ui.horizontal_wrapped(|ui| {
                for (_, label, kind, prefix) in TABS {
                    let mut tab = ui.selectable_label(state.filter == kind, label);
                    if kind == Some(Kind::Discord) {
                        tab = tab.on_hover_text("Posting requires the server's Discord relay and a linked account with permission to post in #general.");
                    }
                    if tab.clicked() {
                        state.select_tab(kind, prefix, ctx, input_id);
                    }
                }
                if ui.add(rose_style::button("Hide")).clicked() {
                    windows.chat_hidden = true;
                    ui.memory_mut(|memory| memory.surrender_focus(input_id));
                }
            });
            ui.separator();
            show_log(ui, "system", 54.0, state.system.iter());
            ui.separator();
            show_log(
                ui,
                ("game", state.filter),
                height,
                state.visible_game_lines(),
            );

            let (input, send) = ui
                .horizontal(|ui| {
                    let editor = state
                        .text_edit(input_id)
                        .desired_width((ui.available_width() - 60.0).max(64.0));
                    let input = add_chat_editor(ui, editor, input_id, true, false);
                    let send = ui.add(rose_style::button("Send")).clicked();
                    (input, send)
                })
                .inner;
            if input.clicked() && !input.has_focus() {
                input.request_focus();
            }
            if input.changed() {
                state.feedback = None;
            }
            if !windows.chat_hidden && (send || enter == Some(EnterAction::Submit)) {
                state.submit_and_update_focus(tx, enter_mode, send, Some(&input));
            }
            if let Some(feedback) = state.feedback {
                ui.colored_label(Kind::Announce.color(), feedback);
            }
        });
    if enter == Some(EnterAction::Focus) {
        if let Some(window) = window {
            // egui temporarily disables a new window while measuring it for the first time.
            ctx.memory_mut(|memory| {
                if !memory.has_focus(input_id) {
                    memory.request_focus(input_id);
                }
            });
            ctx.move_to_top(window.response.layer_id);
        }
    }
}

fn exposed_editor_rect(
    mut rect: egui::Rect,
    covers: impl IntoIterator<Item = egui::Rect>,
) -> Option<egui::Rect> {
    let fits = |rect: &egui::Rect| rect.width() >= 34.0 && rect.height() >= 18.0;
    for cover in covers {
        let overlap = rect.intersect(cover);
        if overlap.is_positive() {
            rect = [
                egui::Rect::from_min_max(rect.min, egui::pos2(overlap.left(), rect.bottom())),
                egui::Rect::from_min_max(egui::pos2(overlap.right(), rect.top()), rect.max),
                egui::Rect::from_min_max(rect.min, egui::pos2(rect.right(), overlap.top())),
                egui::Rect::from_min_max(egui::pos2(rect.left(), overlap.bottom()), rect.max),
            ]
            .into_iter()
            .filter(fits)
            .max_by(|a, b| a.area().total_cmp(&b.area()))?;
        }
    }
    fits(&rect).then_some(rect)
}

fn rml_editor_layer(
    ctx: &egui::Context,
    rect: Option<egui::Rect>,
    pointer_enabled: bool,
) -> egui::LayerId {
    // egui expands Area hit boxes by the window resize grab radius. Inset the
    // registered box so the expanded area still can't intercept adjacent Rml controls.
    let inset = ctx.style().interaction.resize_grab_radius_side + 1.0;
    let hit = rect
        .map(|rect| rect.shrink(inset))
        .filter(|r| r.is_positive());
    let area =
        hit.unwrap_or_else(|| egui::Rect::from_min_size(ctx.screen_rect().min, egui::Vec2::ZERO));
    egui::Area::new(egui::Id::new("rmlui-chat-editor-area"))
        .order(egui::Order::Background)
        .fixed_pos(area.min)
        .interactable(pointer_enabled && hit.is_some())
        .enabled(false) // The area registers a layer, but only the TextEdit handles input.
        .show(ctx, |ui| ui.set_min_size(area.size()))
        .response
        .layer_id
}

fn draw_rml_editor(
    ctx: &egui::Context,
    state: &mut UiStateChatbox,
    rect: Option<egui::Rect>,
    pointer_enabled: bool,
    keyboard_enabled: bool,
    pointer_over_rml: bool,
) -> Option<egui::Response> {
    let layer = rml_editor_layer(ctx, rect, pointer_enabled);
    let rect = rect?;
    let font = egui::FontId::proportional(13.0);
    let row_height = ctx.fonts(|fonts| fonts.row_height(&font));
    let text_rect = rect.shrink2(egui::vec2(
        5.0,
        ((rect.height() - row_height) / 2.0).max(0.0),
    ));
    let mut ui = egui::Ui::new(
        ctx.clone(),
        layer,
        layer.id.with("text"),
        text_rect,
        rect.shrink(1.0),
    );
    ui.set_enabled(keyboard_enabled);
    let selection = &mut ui.visuals_mut().selection;
    selection.stroke.color = egui::Color32::from_rgb(223, 206, 155);
    selection.bg_fill = egui::Color32::from_rgba_unmultiplied(105, 167, 145, 110);
    let id = rml_chat_input_id();
    let editor = state
        .text_edit(id)
        .frame(false)
        .margin(egui::Vec2::ZERO)
        .font(font)
        .text_color(egui::Color32::from_rgb(245, 237, 218))
        .desired_width(text_rect.width());
    Some(add_chat_editor(
        &mut ui,
        editor,
        id,
        pointer_enabled,
        pointer_over_rml,
    ))
}

fn draw_rml_chatbox(
    ctx: &egui::Context,
    state: &mut UiStateChatbox,
    windows: &mut UiStateWindows,
    tx: Option<&UnboundedSender<ClientMessage>>,
    enter_mode: bool,
    port: &mut RmlUiPort,
) {
    let hide_for_menu = windows.menu_open && port.menu.ready;
    let map_covers_chat = port.minimap.ready && windows.minimap_expanded && !windows.minimap_hidden;
    let keyboard_blocked = map_covers_chat
        || port.scene_blocked_by_ui()
        || ui_modal_open(ctx, windows)
        || ctx.memory(|memory| memory.any_popup_open());
    let pointer_enabled = !keyboard_blocked && !port.native_pointer_blocked();
    let pointer_over_rml = port.pointer_over_ui();
    // Use last-rendered boxes, just as the pointer router does. The editor's
    // layer paints over all Rml documents, so it must not cover higher panels.
    let covers = [
        port.inventory.rect("inventory-window"),
        port.menu.rect("hud-menu-toggle"),
    ]
    .into_iter()
    .flatten()
    .chain(port.chat_editor_covers.iter().copied());
    let panel = &mut port.chat;
    let clicks = panel.take_clicks();
    let clickable = panel.visible && !windows.chat_hidden && pointer_enabled;
    let closed = clickable && clicks.iter().any(|id| id == "chat-close");
    let field = panel
        .rect("chat-input")
        .filter(|_| panel.visible && !hide_for_menu);
    let editor_rect =
        field.and_then(|rect| exposed_editor_rect(rect.intersect(ctx.screen_rect()), covers));
    let covered = field.is_some() && editor_rect.is_none();
    let input_id = rml_chat_input_id();
    if std::mem::take(&mut state.blur_next_frame)
        || windows.chat_hidden
        || keyboard_blocked
        || covered
    {
        ctx.memory_mut(|memory| memory.surrender_focus(input_id));
    }
    let enter = take_enter(
        ctx,
        input_id,
        !keyboard_blocked && !closed && (!covered || windows.chat_hidden),
    );
    if closed {
        windows.chat_hidden = true;
        ctx.memory_mut(|memory| memory.surrender_focus(input_id));
    } else if enter == Some(EnterAction::Focus) {
        windows.chat_hidden = false;
        // When reopening, RmlUi will report its first input box after this frame.
        ctx.memory_mut(|memory| memory.request_focus(input_id));
    }
    panel.visible = !windows.chat_hidden && !hide_for_menu;

    let mut send = false;
    if clickable && !closed {
        for id in clicks {
            if id == "chat-send" {
                send = true;
            } else if let Some((_, _, kind, prefix)) = TABS.into_iter().find(|tab| tab.0 == id) {
                state.select_tab(kind, prefix, ctx, input_id);
            }
        }
    }
    let input = draw_rml_editor(
        ctx,
        state,
        editor_rect.filter(|_| panel.visible && !map_covers_chat),
        pointer_enabled,
        !keyboard_blocked,
        pointer_over_rml,
    );
    if !panel.visible {
        return;
    }
    if let Some(input) = &input {
        if input.clicked() && !input.has_focus() {
            input.request_focus();
        }
        if input.changed() {
            state.feedback = None;
        }
    }
    let enter_submit =
        enter == Some(EnterAction::Submit) && input.as_ref().is_some_and(egui::Response::has_focus);
    if send || enter_submit {
        state.submit_and_update_focus(tx, enter_mode, send, input.as_ref());
    }
    panel.set_class(
        "chat-input",
        "chat-input-focused",
        input.is_some() && ctx.memory(|memory| memory.has_focus(input_id)),
    );
    state.sync_rml(panel);
}

pub fn ui_chatbox_system(
    mut egui: EguiContexts,
    mut state: Local<UiStateChatbox>,
    mut windows: ResMut<UiStateWindows>,
    mut chatbox_events: EventReader<ChatboxEvent>,
    mut rosebrowser_events: EventReader<crate::rosebrowser_features::RoseBrowserEvent>,
    connection: Option<Res<GameConnection>>,
    mut rml_ui: Option<ResMut<RmlUiPort>>,
    config: Res<Config>,
) {
    let tx = connection
        .as_ref()
        .map(|connection| &connection.client_message_tx);
    let ctx = egui.ctx_mut();
    let changed_connection = state.set_connection(tx);
    let rml_ready = rml_ui.as_deref().is_some_and(|port| port.chat.ready);
    ctx.memory_mut(|memory| {
        if changed_connection || rml_ready {
            memory.surrender_focus(chat_input_id());
        }
        if changed_connection || !rml_ready {
            memory.surrender_focus(rml_chat_input_id());
        }
    });
    for event in chatbox_events.iter() {
        state.receive_chat(event);
    }
    for RoseBrowserEvent(message) in rosebrowser_events.iter() {
        state.receive_social(message);
    }
    if let Some(port) = rml_ui.as_deref_mut() {
        if port.chat.ready {
            draw_rml_chatbox(
                ctx,
                &mut state,
                &mut windows,
                tx,
                config.interface.chat_enter_mode,
                port,
            );
            return;
        }
        port.chat.visible = false;
        port.chat.take_clicks();
    }
    if std::mem::take(&mut state.rml.initialized) {
        rml_editor_layer(ctx, None, false);
    }
    draw_chatbox(
        ctx,
        &mut state,
        &mut windows,
        tx,
        config.interface.chat_enter_mode,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn supported_prefixes_and_commands_go_to_game_chat_unchanged() {
        for (text, reset) in [
            ("Bonjour", ""),
            ("!Attention", "!"),
            ("#Bonjour", "#"),
            ("&Bonjour", "&"),
            ("@Rose Bonjour", "@Rose "),
            ("/where", ""),
        ] {
            let submission = prepare_chat(text, None).unwrap().unwrap();
            assert!(
                matches!(submission.message, ClientMessage::Chat { text: sent } if sent == text)
            );
            assert_eq!(submission.reset, reset);
        }
        assert_eq!(
            prepare_chat("@Rose Salut", None).unwrap().unwrap().whisper,
            Some(("Rose", "Salut"))
        );
        assert!(prepare_chat("@Rose ", None).unwrap().is_none());
        for invalid in [
            "@Rose",
            "@ Salut",
            "$Trade",
            "~Ally",
            "Bonjour\0Rose",
            "/discord link",
        ] {
            assert!(prepare_chat(invalid, None).is_err());
        }
    }

    #[test]
    fn discord_is_literal_except_for_game_commands_and_enforces_server_limit() {
        let discord = Some(Kind::Discord);
        assert!(
            matches!(prepare_chat("  @Rose salut 🌹  ", discord).unwrap().unwrap().message,
            ClientMessage::DiscordChat { text } if text == "@Rose salut 🌹")
        );
        assert!(
            matches!(prepare_chat("/where", discord).unwrap().unwrap().message,
            ClientMessage::Chat { text } if text == "/where")
        );
        assert!(prepare_chat("/  discord    link  ", discord).is_err());
        assert!(prepare_chat(&"🌹".repeat(240), discord).is_ok());
        assert!(prepare_chat(&"🌹".repeat(241), discord).is_err());
    }

    #[test]
    fn support_roster_is_hidden_without_suppressing_player_whispers() {
        let mut chat = UiStateChatbox::default();
        for sender in ["Support Panel", "Rose"] {
            chat.receive_chat(&ChatboxEvent::Whisper(
                sender.into(),
                "PLAYER_COUNT|2".into(),
            ));
        }
        assert_eq!(chat.game.len(), 1);
        assert_eq!(chat.game[0].text, "From Rose> PLAYER_COUNT|2");
    }

    #[test]
    fn channel_filters_keep_system_history_and_never_admit_link_codes() {
        let mut chat = UiStateChatbox::default();
        for i in 0..=MAX_LOG_LINES {
            chat.receive_chat(&ChatboxEvent::Say("Rose".into(), i.to_string(), None));
        }
        assert_eq!(chat.game.len(), MAX_LOG_LINES);
        assert_eq!(chat.game[0].text, "Rose> 1");
        chat.receive_chat(&ChatboxEvent::Quest("Quest reward".into()));
        for (channel, text) in [
            (PlayerChatChannel::Party, "Party only"),
            (PlayerChatChannel::Clan, "Clan only"),
            (PlayerChatChannel::WorldShout, "World shout"),
        ] {
            chat.receive_social(&ServerMessage::PlayerChat {
                channel,
                name: "Rose".into(),
                text: text.into(),
                staff_role: None,
            });
        }
        chat.receive_social(&ServerMessage::DiscordChat {
            name: "DiscordUser".into(),
            text: "🌹".repeat(400),
        });
        chat.receive_social(&ServerMessage::DiscordChat {
            name: String::new(),
            text: "private payload".into(),
        });
        chat.receive_social(&ServerMessage::DiscordLinkCode {
            code: "private payload".into(),
        });
        assert!(chat
            .visible_game_lines()
            .all(|line| line.kind != Kind::Discord));
        assert!(chat
            .visible_game_lines()
            .any(|line| line.text == "[World] Rose> World shout"));

        chat.filter = Some(Kind::Discord);
        let lines: Vec<_> = chat.visible_game_lines().collect();
        assert_eq!(lines.len(), 1);
        assert!(lines[0].text.starts_with("[Discord] DiscordUser> "));
        assert_eq!(lines[0].text.chars().count(), MAX_DISPLAY_CHARS + 3);

        chat.receive_social(&ServerMessage::DiscordChat {
            name: "@another_user".into(),
            text: "New Discord message".into(),
        });
        assert_eq!(
            chat.visible_game_lines().last().unwrap().text,
            "[Discord] @another_user> New Discord message"
        );
        chat.filter = None;
        assert_eq!(
            chat.visible_game_lines().last().unwrap().text,
            "[World] Rose> World shout"
        );

        for (kind, expected) in [
            (Kind::Party, "Rose> Party only"),
            (Kind::Clan, "Rose> Clan only"),
            (Kind::World, "[World] Rose> World shout"),
        ] {
            chat.filter = Some(kind);
            let lines: Vec<_> = chat
                .visible_game_lines()
                .map(|line| line.text.as_str())
                .collect();
            assert_eq!(lines, [expected]);
        }
        assert_eq!(chat.system[0].text, "Quest reward");
    }

    #[test]
    fn staff_chat_styles_only_the_authenticated_sender() {
        let mut chat = UiStateChatbox::default();
        chat.receive_chat(&ChatboxEvent::Say(
            "Rose".into(),
            "bonjour".into(),
            Some(StaffRole::Admin),
        ));
        assert_eq!(
            chat.game[0].parts().collect::<Vec<_>>(),
            [
                ("[ADMIN] Rose", Some(StaffBadge(StaffRole::Admin))),
                ("> bonjour", None),
            ]
        );
        for (channel, kind) in [
            (PlayerChatChannel::Whisper, Kind::Whisper),
            (PlayerChatChannel::Shout, Kind::Shout),
            (PlayerChatChannel::Party, Kind::Party),
            (PlayerChatChannel::Clan, Kind::Clan),
            (PlayerChatChannel::WorldShout, Kind::World),
        ] {
            chat.receive_social(&ServerMessage::PlayerChat {
                channel,
                name: "Taro <3".into(),
                text: "<b>Bonjour</b>".into(),
                staff_role: Some(StaffRole::Support),
            });
            let line = chat.game.back().unwrap();
            assert!(line.kind == kind);
            let markup = rml_log(std::iter::once(line));
            assert!(markup.contains("<span style=\"color: #6be6b2\">[SUPPORT] Taro &lt;3</span>&gt; &lt;b&gt;Bonjour&lt;/b&gt;"));
        }
        chat.receive_chat(&ChatboxEvent::Say(
            "[ADMIN] Rose".into(),
            "bonjour".into(),
            None,
        ));
        assert_eq!(
            chat.game.back().unwrap().parts().collect::<Vec<_>>(),
            [("[ADMIN] Rose> bonjour", None)]
        );

        chat.named(
            Kind::Say,
            &"🌹".repeat(350),
            "hello",
            Some(StaffRole::Support),
        );
        let line = chat.game.back().unwrap();
        assert_eq!(line.text.chars().count(), MAX_DISPLAY_CHARS + 3);
        assert!(line.parts().next().unwrap().0.ends_with('🌹'));
        assert_eq!(line.parts().last(), Some(("...", None)));
    }

    #[test]
    fn rml_history_keeps_markup_and_bindings_literal() {
        let line = Line {
            kind: Kind::System,
            time: "07:01:02".into(),
            text: "<div id=\"chat-send\">& {{not_chat}}</div>\0".into(),
            staff_name: None,
        };
        let markup = rml_log(std::iter::once(&line));
        assert!(markup.contains("class=\"chat-system\""));
        assert!(markup.contains("[07:01:02]"));
        assert!(markup.contains("not_chat"));
        assert!(!markup.contains("<div id=\"chat-send\""));
        assert!(!markup.contains("{{"));
        assert!(!markup.contains('\0'));
    }

    #[test]
    fn rml_editor_layer_does_not_intercept_a_cover_or_adjacent_button() {
        let ctx = egui::Context::default();
        let field = egui::Rect::from_min_max(egui::pos2(20.0, 100.0), egui::pos2(300.0, 126.0));
        let cover = egui::Rect::from_min_max(egui::pos2(240.0, 10.0), egui::pos2(320.0, 200.0));
        let exposed = exposed_editor_rect(field, [cover]).unwrap();
        assert_eq!(exposed.right(), cover.left());
        assert!(exposed_editor_rect(field, [field]).is_none());
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            let layer = rml_editor_layer(ctx, Some(exposed), true);
            assert_eq!(ctx.layer_id_at(exposed.center()), Some(layer));
            for point in [egui::pos2(240.0, 113.0), egui::pos2(100.0, 99.0)] {
                assert_eq!(ctx.layer_id_at(point), Some(egui::LayerId::background()));
            }
        });
    }

    #[test]
    fn rml_enter_reopens_before_layout_without_submitting_the_hidden_draft() {
        let ctx = egui::Context::default();
        let mut chat = UiStateChatbox {
            draft: "Draft".into(),
            ..Default::default()
        };
        let mut windows = UiStateWindows {
            chat_hidden: true,
            ..Default::default()
        };
        let mut port = RmlUiPort::default();
        port.chat.ready = true;
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let enter = |pressed| egui::Event::Key {
            key: egui::Key::Enter,
            pressed,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        for events in [vec![enter(true)], vec![enter(false), enter(true)]] {
            let _ = ctx.run(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ctx| {
                    draw_rml_chatbox(ctx, &mut chat, &mut windows, Some(&tx), true, &mut port);
                    assert!(!windows.chat_hidden && port.chat.visible);
                    assert!(ctx.memory(|memory| memory.has_focus(rml_chat_input_id())));
                },
            );
            assert!(rx.try_recv().is_err());
            assert_eq!(chat.draft, "Draft");
        }
    }

    #[test]
    fn enter_mode_keeps_empty_or_rejected_chat_editable_and_blurs_after_send() {
        let ctx = egui::Context::default();
        let mut chat = UiStateChatbox::default();
        let mut windows = UiStateWindows::default();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let enter = |pressed| egui::Event::Key {
            key: egui::Key::Enter,
            pressed,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        let mut frame = |events, sender| {
            let _ = ctx.run(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ctx| {
                    draw_chatbox(ctx, &mut chat, &mut windows, sender, true);
                },
            );
            (
                ctx.wants_keyboard_input(),
                chat.feedback,
                chat.draft.clone(),
            )
        };
        assert!(!frame(vec![], None).0);
        assert!(frame(vec![enter(true)], None).0);
        assert!(frame(vec![enter(false), enter(true)], None).0);
        assert!(frame(vec![enter(false)], None).0);

        let (focused, feedback, draft) = frame(
            vec![egui::Event::Text("Je suis prêt".into()), enter(true)],
            None,
        );
        assert!(focused && feedback.is_some());
        assert_eq!(draft, "Je suis prêt");
        assert!(frame(vec![enter(false)], None).0);

        assert!(frame(vec![enter(true)], Some(&tx)).0);
        assert!(
            matches!(rx.try_recv(), Ok(ClientMessage::Chat { text }) if text == "Je suis prêt")
        );
        assert_eq!(
            frame(vec![enter(false)], Some(&tx)),
            (false, None, String::new())
        );
        assert!(frame(vec![enter(true)], Some(&tx)).0);
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn enter_reopens_focuses_and_sends_without_repeating_or_stealing_focus() {
        let ctx = egui::Context::default();
        let mut chat = UiStateChatbox::default();
        let mut windows = UiStateWindows {
            chat_hidden: true,
            ..Default::default()
        };
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut frame = |events: Vec<egui::Event>| {
            let _ = ctx.run(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ctx| {
                    draw_chatbox(ctx, &mut chat, &mut windows, Some(&tx), false);
                },
            );
            (windows.chat_hidden, ctx.wants_keyboard_input())
        };
        let enter = |pressed| egui::Event::Key {
            key: egui::Key::Enter,
            pressed,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        assert_eq!(frame(vec![]), (true, false));
        assert_eq!(frame(vec![enter(true)]), (false, true));
        assert_eq!(
            frame(vec![egui::Event::Text("Bon".into()), enter(true)]),
            (false, true)
        );
        assert!(rx.try_recv().is_err());
        assert_eq!(
            frame(vec![
                enter(false),
                egui::Event::Text("jour".into()),
                enter(true)
            ]),
            (false, true)
        );
        assert!(matches!(rx.try_recv(), Ok(ClientMessage::Chat { text }) if text == "Bonjour"));
        assert_eq!(frame(vec![enter(false), enter(true)]), (false, true));
        assert_eq!(frame(vec![enter(false)]), (false, false));
        assert!(rx.try_recv().is_err());

        assert_eq!(frame(vec![enter(true)]), (false, true));
        assert_eq!(
            frame(vec![
                enter(false),
                egui::Event::Text("#".into()),
                enter(true)
            ]),
            (false, true)
        );
        assert_eq!(
            frame(vec![enter(false)]),
            (false, true),
            "a channel prefix is not an empty field"
        );
        assert!(rx.try_recv().is_err());

        let _ = ctx.run(
            egui::RawInput {
                events: vec![enter(true)],
                ..Default::default()
            },
            |ctx| {
                ctx.memory_mut(|memory| memory.request_focus(egui::Id::new("other_editor")));
                assert!(take_enter(ctx, chat_input_id(), true).is_none());
                assert!(ctx.input(|input| input.key_pressed(egui::Key::Enter)));
            },
        );
    }
}
