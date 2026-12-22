use std::collections::{BTreeMap, BTreeSet, VecDeque};

use bevy::{
    prelude::{Entity, EventReader, EventWriter, Local, Query, Res, ResMut, With},
    window::{CursorGrabMode, PrimaryWindow, Window},
};
use bevy_egui::{egui, EguiContexts};
use rose_game_common::{
    components::CharacterInfo,
    messages::{
        client::ClientMessage,
        server::{FriendInfo, PlayerChatChannel, ServerMessage, StaffRole},
    },
};
use rose_network_common::{Packet, PacketReader, PacketWriter};
use rose_network_irose::{
    game_client_packets::{ClientPackets, PacketClientFriendCommand, PacketClientWorldShout},
    game_server_packets::{PacketServerFriendCommand, ServerPackets},
};
use tokio::sync::mpsc::{UnboundedSender, WeakUnboundedSender};

use super::RoseBrowserEvent;
use crate::{
    components::PlayerCharacter,
    events::ChatboxEvent,
    resources::GameConnection,
    ui::{rose_style, UiStateWindows},
};

#[cfg(feature = "rmlui")]
use crate::{
    rmlui::RmlUiPort,
    ui::{native_ui_blocks_rml_pointer, UiStateDragAndDrop},
};

#[cfg(feature = "rmlui")]
mod rml;

pub(super) fn encode_client(message: &ClientMessage) -> Option<Packet> {
    let friend = match message {
        ClientMessage::DiscordChat { text } => {
            let mut writer = PacketWriter::new(ClientPackets::DiscordChat as u16);
            writer.write_null_terminated_utf8(text);
            return Some(writer.into());
        }
        ClientMessage::WorldShout { item_slot, text } => {
            return Some(Packet::from(&PacketClientWorldShout {
                item_slot: *item_slot,
                text,
            }));
        }
        ClientMessage::FriendListRequest => PacketClientFriendCommand::ListRequest,
        ClientMessage::FriendRequest { target_name } => PacketClientFriendCommand::Request {
            target_name: target_name.clone(),
        },
        ClientMessage::FriendRequestReply {
            requester_name,
            accepted,
        } => PacketClientFriendCommand::RequestReply {
            requester_name: requester_name.clone(),
            accepted: *accepted,
        },
        ClientMessage::FriendRemove { friend_name } => PacketClientFriendCommand::Remove {
            friend_name: friend_name.clone(),
        },
        ClientMessage::FriendMessage { target_name, text } => PacketClientFriendCommand::Message {
            target_name: target_name.clone(),
            text: text.clone(),
        },
        _ => return None,
    };
    Some(Packet::from(&friend))
}

pub(super) fn decode_server(packet: &Packet) -> anyhow::Result<Option<ServerMessage>> {
    if packet.command == ServerPackets::FriendCommand as u16 {
        let message = match PacketServerFriendCommand::try_from(packet)? {
            PacketServerFriendCommand::List { friends } => ServerMessage::FriendList {
                friends: friends
                    .into_iter()
                    .map(|(name, online)| FriendInfo { name, online })
                    .collect(),
            },
            PacketServerFriendCommand::Request { requester_name } => {
                ServerMessage::FriendRequest { requester_name }
            }
            PacketServerFriendCommand::RequestResult {
                target_name,
                accepted,
            } => ServerMessage::FriendRequestResult {
                target_name,
                accepted,
            },
            PacketServerFriendCommand::StatusChanged { name, online } => {
                ServerMessage::FriendStatusChanged { name, online }
            }
            PacketServerFriendCommand::Removed { name } => ServerMessage::FriendRemoved { name },
            PacketServerFriendCommand::ActionError { message } => {
                ServerMessage::FriendActionError { message }
            }
            PacketServerFriendCommand::Message { from, text } => {
                ServerMessage::FriendMessage { from, text }
            }
        };
        return Ok(Some(message));
    }

    let channel = match packet.command {
        command if command == ServerPackets::Whisper as u16 => Some(PlayerChatChannel::Whisper),
        command if command == ServerPackets::ShoutChat as u16 => Some(PlayerChatChannel::Shout),
        command if command == ServerPackets::PartyChat as u16 => Some(PlayerChatChannel::Party),
        command if command == ServerPackets::ClanChat as u16 => Some(PlayerChatChannel::Clan),
        command if command == ServerPackets::WorldShoutChat as u16 => {
            Some(PlayerChatChannel::WorldShout)
        }
        command if command == ServerPackets::DiscordChat as u16 => None,
        _ => return Ok(None),
    };
    let mut reader = PacketReader::from(packet);
    let name = reader.read_null_terminated_utf8()?;
    // An empty Discord sender is private account-link data, not a chat line.
    if channel.is_none() && name.is_empty() {
        return Ok(None);
    }
    let text = reader.read_null_terminated_utf8()?;
    if let Some(channel) = channel {
        // The fork appends exactly one optional display badge after the legacy strings.
        let staff_role = if name.len() + text.len() + 3 == packet.data.len() {
            match reader.read_u8()? {
                value if value == StaffRole::Admin as u8 => Some(StaffRole::Admin),
                value if value == StaffRole::Support as u8 => Some(StaffRole::Support),
                _ => None,
            }
        } else {
            None
        };
        if staff_role.is_none()
            && matches!(
                channel,
                PlayerChatChannel::Whisper | PlayerChatChannel::Shout
            )
        {
            // Keep the legacy event path for plain messages, including SERVER command replies.
            return Ok(None);
        }
        Ok(Some(ServerMessage::PlayerChat {
            channel,
            name: name.into(),
            text: text.into(),
            staff_role,
        }))
    } else if text.is_empty() || name.len() + text.len() + 2 != packet.data.len() {
        Ok(None)
    } else {
        Ok(Some(ServerMessage::DiscordChat {
            name: name.into(),
            text: text.into(),
        }))
    }
}

pub(super) fn is_message(message: &ServerMessage) -> bool {
    matches!(
        message,
        ServerMessage::PlayerChat { .. }
            | ServerMessage::DiscordChat { .. }
            | ServerMessage::FriendList { .. }
            | ServerMessage::FriendRequest { .. }
            | ServerMessage::FriendRequestResult { .. }
            | ServerMessage::FriendStatusChanged { .. }
            | ServerMessage::FriendRemoved { .. }
            | ServerMessage::FriendActionError { .. }
            | ServerMessage::FriendMessage { .. }
    )
}

const MAX_PRIVATE_HISTORY: usize = 100;
const MAX_PRIVATE_CHARS: usize = 256;
const FALLBACK_NAME_EDITOR: &str = "rose_friend_name";

#[derive(Default)]
struct Conversation {
    open: bool,
    bring_to_top: bool,
    draft: String,
    feedback: Option<&'static str>,
    lines: VecDeque<(bool, String)>,
}

impl Conversation {
    fn open(&mut self) {
        self.open = true;
        self.bring_to_top = true;
    }

    fn record(&mut self, from_self: bool, text: String) {
        if self.lines.len() == MAX_PRIVATE_HISTORY {
            self.lines.pop_front();
        }
        self.lines.push_back((from_self, text));
    }

    fn show(&mut self, ctx: &egui::Context, peer: &str, tx: &UnboundedSender<ClientMessage>) {
        if !self.open {
            return;
        }
        let id = egui::Id::new(("rose_private_chat", peer));
        let input_id = id.with("message");
        let mut open = self.open;
        let window = egui::Window::new(format!("Private chat – {peer}"))
            .id(id)
            .frame(rose_style::panel())
            .default_width(300.0)
            .open(&mut open)
            .show(ctx, |ui| {
                egui::ScrollArea::vertical()
                    .max_height(155.0)
                    .auto_shrink([false; 2])
                    .stick_to_bottom(true)
                    .show(ui, |ui| {
                        for (from_self, text) in &self.lines {
                            let author = if *from_self { "You" } else { peer };
                            ui.label(format!("{author}: {text}"));
                        }
                    });
                let enter = editor_enter(ctx, input_id);
                ui.horizontal(|ui| {
                    let input = ui.add(
                        egui::TextEdit::singleline(&mut self.draft)
                            .id(input_id)
                            .desired_width((ui.available_width() - 60.0).max(64.0))
                            .hint_text("Private message"),
                    );
                    if input.changed() {
                        self.feedback = None;
                    }
                    if ui.add(rose_style::button("Send")).clicked() || enter {
                        self.send(peer, tx);
                        input.request_focus();
                    }
                });
                if let Some(feedback) = self.feedback {
                    ui.label(feedback);
                }
            });
        self.open = open;
        if !open {
            ctx.memory_mut(|memory| memory.surrender_focus(input_id));
        } else if std::mem::take(&mut self.bring_to_top) {
            if let Some(window) = window {
                ctx.move_to_top(window.response.layer_id);
            }
        }
    }

    fn send(&mut self, peer: &str, tx: &UnboundedSender<ClientMessage>) {
        let text = self.draft.trim();
        if text.is_empty() {
            return;
        }
        if self.draft.chars().any(char::is_control) || text.chars().count() > MAX_PRIVATE_CHARS {
            self.feedback = Some("Private messages must fit on one line (256 characters max).");
        } else if tx
            .send(ClientMessage::FriendMessage {
                target_name: peer.into(),
                text: text.into(),
            })
            .is_ok()
        {
            self.record(true, text.into());
            self.draft.clear();
            self.feedback = None;
        } else {
            self.feedback = Some("Not connected to the game server.");
        }
    }
}

#[derive(Default)]
pub(super) struct SocialUi {
    connection: Option<WeakUnboundedSender<ClientMessage>>,
    friends: Vec<FriendInfo>,
    requests: BTreeSet<String>,
    conversations: BTreeMap<String, Conversation>,
    add_name: String,
    confirm_remove: Option<String>,
    feedback: Option<String>,
    loaded: bool,
    refresh: bool,
    was_open: bool,
}

impl SocialUi {
    fn start_session(&mut self, tx: &UnboundedSender<ClientMessage>) -> bool {
        if self
            .connection
            .as_ref()
            .and_then(WeakUnboundedSender::upgrade)
            .is_some_and(|previous| previous.same_channel(tx))
        {
            return false;
        }
        *self = Self {
            connection: Some(tx.downgrade()),
            ..Self::default()
        };
        true
    }

    fn has_friend(&self, name: &str) -> bool {
        self.friends.iter().any(|friend| friend.name == name)
    }

    fn count_summary(&self) -> String {
        let online = self.friends.iter().filter(|friend| friend.online).count();
        format!("{online} online / {} friends", self.friends.len())
    }

    fn sort_friends(&mut self) {
        self.friends
            .sort_by_cached_key(|friend| (!friend.online, friend.name.to_ascii_lowercase()));
    }

    fn remove(&mut self, name: &str) {
        self.friends.retain(|friend| friend.name != name);
        if self.confirm_remove.as_deref() == Some(name) {
            self.confirm_remove = None;
        }
        if let Some(conversation) = self.conversations.get_mut(name) {
            conversation.open = false;
        }
    }

    fn receive(&mut self, message: &ServerMessage) -> Option<String> {
        match message {
            ServerMessage::FriendList { friends } => {
                self.friends.clone_from(friends);
                self.sort_friends();
                self.loaded = true;
                if self
                    .confirm_remove
                    .as_deref()
                    .is_some_and(|name| !self.has_friend(name))
                {
                    self.confirm_remove = None;
                }
            }
            ServerMessage::FriendRequest { requester_name } => {
                if self.requests.insert(requester_name.clone()) {
                    return Some(format!(
                        "{requester_name} wants to add you. Open Friends to respond."
                    ));
                }
            }
            ServerMessage::FriendRequestResult {
                target_name,
                accepted,
            } => {
                self.refresh |= accepted;
                let result = if *accepted { "accepted" } else { "declined" };
                return Some(format!("{target_name} {result} your friend request."));
            }
            ServerMessage::FriendStatusChanged { name, online } => {
                if let Some(friend) = self.friends.iter_mut().find(|friend| friend.name == *name) {
                    if friend.online != *online {
                        friend.online = *online;
                        self.sort_friends();
                        let status = if *online { "online" } else { "offline" };
                        return Some(format!("{name} is now {status}."));
                    }
                } else {
                    self.refresh = true;
                }
            }
            ServerMessage::FriendRemoved { name } => {
                self.remove(name);
                return Some(format!("{name} removed you from their friend list."));
            }
            ServerMessage::FriendActionError { message } => {
                let message = if message.is_empty() {
                    "That friend action failed."
                } else {
                    message
                };
                self.feedback = Some(message.into());
                return Some(message.into());
            }
            ServerMessage::FriendMessage { from, text } => {
                let conversation = self.conversations.entry(from.clone()).or_default();
                conversation.record(false, text.clone());
                if !conversation.open {
                    conversation.open();
                }
            }
            _ => {}
        }
        None
    }

    fn draw_friends(&mut self, ui: &mut egui::Ui) -> Option<FriendAction> {
        let mut action = None;
        ui.horizontal(|ui| {
            ui.label(self.count_summary());
            if ui.add(rose_style::button("Refresh")).clicked() {
                action = Some(FriendAction::Refresh);
            }
        });
        ui.horizontal(|ui| {
            let input_id = egui::Id::new(FALLBACK_NAME_EDITOR);
            let enter = editor_enter(ui.ctx(), input_id);
            ui.add(
                egui::TextEdit::singleline(&mut self.add_name)
                    .id(input_id)
                    .hint_text("Player name"),
            );
            if ui.add(rose_style::button("Add")).clicked() || enter {
                action = Some(FriendAction::Request);
            }
        });
        if let Some(feedback) = &self.feedback {
            ui.label(feedback);
        }
        if let Some(name) = &self.confirm_remove {
            ui.label(format!("Remove {name} from your friend list?"));
            ui.horizontal(|ui| {
                if ui.add(rose_style::button("Confirm")).clicked() {
                    action = Some(FriendAction::Remove(name.clone()));
                }
                if ui.button("Cancel").clicked() {
                    action = Some(FriendAction::CancelRemove(name.clone()));
                }
            });
        }
        ui.separator();
        if !self.loaded {
            ui.label("Waiting for the friend list…");
        }
        egui::ScrollArea::vertical()
            .max_height(260.0)
            .show(ui, |ui| {
                if !self.requests.is_empty() {
                    ui.heading("Incoming requests");
                    for name in &self.requests {
                        ui.push_id(("request", name), |ui| {
                            ui.horizontal(|ui| {
                                ui.label(name);
                                if ui.add(rose_style::button("Accept")).clicked() {
                                    action = Some(FriendAction::Reply(name.clone(), true));
                                }
                                if ui.add(rose_style::button("Decline")).clicked() {
                                    action = Some(FriendAction::Reply(name.clone(), false));
                                }
                            })
                        });
                    }
                    ui.separator();
                }
                for friend in &self.friends {
                    ui.push_id(("friend", &friend.name), |ui| {
                        ui.horizontal(|ui| {
                            ui.label(if friend.online { "Online" } else { "Offline" });
                            ui.label(&friend.name);
                            if ui.add(rose_style::button("Message")).clicked() {
                                action = Some(FriendAction::Chat(friend.name.clone()));
                            }
                            if ui.add(rose_style::button("Remove")).clicked() {
                                action = Some(FriendAction::ConfirmRemove(friend.name.clone()));
                            }
                        })
                    });
                }
            });
        action
    }

    fn act(
        &mut self,
        action: FriendAction,
        tx: &UnboundedSender<ClientMessage>,
        own_name: Option<&str>,
    ) {
        let message = match &action {
            FriendAction::Refresh => {
                self.refresh = true;
                return;
            }
            FriendAction::Request => {
                let name = self.add_name.trim();
                if let Err(error) = validate_friend_name(name, own_name) {
                    self.feedback = Some(error.into());
                    return;
                }
                ClientMessage::FriendRequest {
                    target_name: name.into(),
                }
            }
            FriendAction::Reply(name, accepted) if self.requests.contains(name) => {
                ClientMessage::FriendRequestReply {
                    requester_name: name.clone(),
                    accepted: *accepted,
                }
            }
            FriendAction::Remove(name)
                if self.confirm_remove.as_ref() == Some(name) && self.has_friend(name) =>
            {
                ClientMessage::FriendRemove {
                    friend_name: name.clone(),
                }
            }
            FriendAction::ConfirmRemove(name) if self.has_friend(name) => {
                self.confirm_remove = Some(name.clone());
                return;
            }
            FriendAction::CancelRemove(name) if self.confirm_remove.as_ref() == Some(name) => {
                self.confirm_remove = None;
                return;
            }
            FriendAction::Chat(name) if self.has_friend(name) => {
                self.conversations.entry(name.clone()).or_default().open();
                return;
            }
            _ => return,
        };
        if tx.send(message).is_err() {
            self.feedback = Some("Not connected to the game server.".into());
            return;
        }
        self.feedback = None;
        match action {
            FriendAction::Request => {
                self.add_name.clear();
                self.feedback = Some("Friend request submitted.".into());
            }
            FriendAction::Reply(name, accepted) => {
                self.requests.remove(&name);
                // The server notifies the requester, not the player accepting.
                self.refresh |= accepted;
            }
            FriendAction::Remove(name) => {
                self.remove(&name);
                self.refresh = true;
            }
            _ => {}
        }
    }
}

enum FriendAction {
    Refresh,
    Request,
    Reply(String, bool),
    Remove(String),
    ConfirmRemove(String),
    CancelRemove(String),
    Chat(String),
}

fn validate_friend_name(name: &str, own_name: Option<&str>) -> Result<(), &'static str> {
    if !(4..=20).contains(&name.len()) || !name.bytes().all(|c| c.is_ascii_alphanumeric()) {
        Err("Player name must contain 4–20 letters or numbers.")
    } else if own_name.is_some_and(|own_name| own_name.eq_ignore_ascii_case(name)) {
        Err("You cannot add yourself as a friend.")
    } else {
        Ok(())
    }
}

fn editor_enter(ctx: &egui::Context, input_id: egui::Id) -> bool {
    ctx.memory(|memory| memory.has_focus(input_id))
        && ctx.input_mut(|input| {
            if !input.raw.focused {
                return false;
            }
            let mut fresh = false;
            input.events.retain(|event| match event {
                egui::Event::Key {
                    key: egui::Key::Enter,
                    pressed: true,
                    repeat,
                    modifiers,
                } => {
                    fresh |= !repeat && modifiers.is_none();
                    false
                }
                _ => true,
            });
            fresh
        })
}

fn reset_name_editor(ctx: &egui::Context, id: egui::Id) {
    ctx.memory_mut(|memory| memory.surrender_focus(id));
    // egui remembers undo and composition state independently of the draft.
    egui::text_edit::TextEditState::default().store(ctx, id);
}

fn reset_name_editors(ctx: &egui::Context) {
    reset_name_editor(ctx, egui::Id::new(FALLBACK_NAME_EDITOR));
    #[cfg(feature = "rmlui")]
    reset_name_editor(ctx, egui::Id::new(rml::NAME_EDITOR));
}

fn friends_input_enabled(ctx: &egui::Context, windows: &UiStateWindows) -> bool {
    ctx.input(|input| input.raw.focused)
        && !windows.menu_open
        && !windows.settings_open
        && !windows.exit_open
        && !windows.create_clan_open
        && !windows.party_options_open
        && !ctx.memory(|memory| memory.any_popup_open())
        && !ctx.data(|data| {
            data.get_temp(egui::Id::new("rose_message_box_modal"))
                .unwrap_or(false)
        })
}

pub(super) fn ui_system(
    mut egui: EguiContexts,
    mut state: Local<SocialUi>,
    mut windows: ResMut<UiStateWindows>,
    mut events: EventReader<RoseBrowserEvent>,
    mut chat: EventWriter<ChatboxEvent>,
    connection: Option<Res<GameConnection>>,
    player: Query<&CharacterInfo, With<PlayerCharacter>>,
    primary_window: Query<(Entity, &Window), With<PrimaryWindow>>,
    #[cfg(feature = "rmlui")] mut port: Option<ResMut<RmlUiPort>>,
    #[cfg(feature = "rmlui")] dnd: Option<Res<UiStateDragAndDrop>>,
) {
    let (ctx, focused) =
        primary_window
            .get_single()
            .ok()
            .map_or((None, false), |(entity, window)| {
                (
                    egui.try_ctx_for_window_mut(entity),
                    window.focused && window.cursor.grab_mode == CursorGrabMode::None,
                )
            });
    let Some(connection) =
        connection.filter(|connection| !connection.client_message_tx.is_closed())
    else {
        events.clear();
        if state.connection.is_some() {
            if let Some(ctx) = ctx {
                reset_name_editors(ctx);
            }
        }
        *state = SocialUi::default();
        #[cfg(feature = "rmlui")]
        if let Some(port) = port.as_deref_mut() {
            rml::hide(&mut port.friends);
        }
        return;
    };
    let tx = &connection.client_message_tx;
    let new_session = state.start_session(tx);
    for RoseBrowserEvent(message) in events.iter() {
        if let Some(notice) = state.receive(message) {
            chat.send(ChatboxEvent::System(format!("[Friends] {notice}")));
        }
    }

    if windows.friends_open && !state.was_open {
        state.refresh = true;
    }
    if let Some(ctx) = ctx.as_deref() {
        if new_session {
            reset_name_editors(ctx);
        }
        let enabled = !new_session && focused && friends_input_enabled(ctx, &windows);
        #[cfg(feature = "rmlui")]
        let enabled = enabled
            && !dnd.as_deref().is_some_and(|dnd| dnd.dragged_item.is_some())
            && !port.as_deref().is_some_and(|port| {
                port.native_pointer_blocked()
                    || port.message_box.visible
                    || dnd
                        .as_deref()
                        .is_some_and(|dnd| native_ui_blocks_rml_pointer(ctx, &windows, dnd, port))
            });
        let own_name = player
            .get_single()
            .ok()
            .map(|character| character.name.as_str());

        #[cfg(feature = "rmlui")]
        let using_rml = port.as_deref_mut().is_some_and(|port| {
            let panel = &mut port.friends;
            // Hide a previous session's document before the pointer router can
            // queue another activation from its last rendered frame.
            if panel.ready
                && windows.friends_open
                && !windows.menu_open
                && !(new_session && panel.visible)
            {
                rml::draw(
                    ctx,
                    panel,
                    &mut state,
                    &mut windows.friends_open,
                    tx,
                    own_name,
                    enabled,
                );
            } else {
                rml::hide(panel);
            }
            panel.ready
        });
        #[cfg(feature = "rmlui")]
        if !port.as_deref().is_some_and(|port| port.friends.visible) {
            rml::blur_name(ctx);
        }
        #[cfg(not(feature = "rmlui"))]
        let using_rml = false;

        let input_id = egui::Id::new(FALLBACK_NAME_EDITOR);
        let show_fallback = windows.friends_open && !windows.menu_open && !using_rml;
        if !show_fallback || !enabled {
            ctx.memory_mut(|memory| memory.surrender_focus(input_id));
        }
        if show_fallback {
            egui::Window::new("Friends")
                .id(egui::Id::new("rose_friends"))
                .frame(rose_style::panel())
                .default_width(340.0)
                .enabled(enabled)
                .open(&mut windows.friends_open)
                .show(ctx, |ui| {
                    if let Some(action) = state.draw_friends(ui).filter(|_| enabled) {
                        state.act(action, tx, own_name);
                    }
                });
        }
        if !windows.friends_open {
            ctx.memory_mut(|memory| memory.surrender_focus(input_id));
        }
    } else {
        #[cfg(feature = "rmlui")]
        if let Some(port) = port.as_deref_mut() {
            rml::hide(&mut port.friends);
        }
    }
    state.was_open = windows.friends_open;
    if !windows.friends_open {
        state.confirm_remove = None;
    }
    if std::mem::take(&mut state.refresh) && tx.send(ClientMessage::FriendListRequest).is_err() {
        state.feedback = Some("Not connected to the game server.".into());
    }
    if let Some(ctx) = ctx {
        for (peer, conversation) in &mut state.conversations {
            conversation.show(ctx, peer, tx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rose_network_irose::{
        game_client_packets::PacketClientDiscordChat, game_server_packets::PacketServerNamedChat,
    };

    #[test]
    fn friend_actions_use_the_local_wire_layout() {
        let cases: [(ClientMessage, &[u8]); 6] = [
            (ClientMessage::FriendListRequest, b"\x03"),
            (
                ClientMessage::FriendRequest {
                    target_name: "Rose".into(),
                },
                b"\x00Rose\0",
            ),
            (
                ClientMessage::FriendRequestReply {
                    requester_name: "Rose".into(),
                    accepted: true,
                },
                b"\x01\x01Rose\0",
            ),
            (
                ClientMessage::FriendRequestReply {
                    requester_name: "Rose".into(),
                    accepted: false,
                },
                b"\x01\x00Rose\0",
            ),
            (
                ClientMessage::FriendRemove {
                    friend_name: "Rose".into(),
                },
                b"\x02Rose\0",
            ),
            (
                ClientMessage::FriendMessage {
                    target_name: "Rose".into(),
                    text: "Salut".into(),
                },
                b"\x04Rose\0Salut\0",
            ),
        ];
        for (message, payload) in cases {
            let packet = encode_client(&message).unwrap();
            assert_eq!(packet.command, 0x7e1);
            assert_eq!(packet.data.as_ref(), payload);
            assert!(PacketClientFriendCommand::try_from(&packet).is_ok());
        }
        assert!(encode_client(&ClientMessage::Chat {
            text: "#Party".into()
        })
        .is_none());
    }

    #[test]
    fn friend_server_replies_use_the_social_route() {
        fn decode(data: &'static [u8]) -> ServerMessage {
            let packet = Packet {
                command: 0x7e2,
                data: data.into(),
            };
            let message = decode_server(&packet).unwrap().unwrap();
            assert!(is_message(&message));
            message
        }
        assert!(
            matches!(decode(b"\x00\x01Rose\0\x00Iris\0"), ServerMessage::FriendList { friends }
            if friends.len() == 2 && friends[0].name == "Rose" && friends[0].online && !friends[1].online)
        );
        assert!(
            matches!(decode(b"\x01Rose\0"), ServerMessage::FriendRequest { requester_name } if requester_name == "Rose")
        );
        assert!(
            matches!(decode(b"\x02\x01Rose\0"), ServerMessage::FriendRequestResult { target_name, accepted: true } if target_name == "Rose")
        );
        assert!(
            matches!(decode(b"\x03\x00Rose\0"), ServerMessage::FriendStatusChanged { name, online: false } if name == "Rose")
        );
        assert!(
            matches!(decode(b"\x04Rose\0"), ServerMessage::FriendRemoved { name } if name == "Rose")
        );
        assert!(
            matches!(decode(b"\x05Error\0"), ServerMessage::FriendActionError { message } if message == "Error")
        );
        assert!(
            matches!(decode(b"\x06Rose\0Salut\0"), ServerMessage::FriendMessage { from, text } if from == "Rose" && text == "Salut")
        );
        assert!(decode_server(&Packet {
            command: 0x7e2,
            data: (&b"\x06Rose\0"[..]).into()
        })
        .is_err());
    }

    #[test]
    fn named_player_chat_keeps_channels_and_accepts_optional_badges() {
        for (command, opcode) in [
            (ServerPackets::Whisper, 0x784),
            (ServerPackets::ShoutChat, 0x785),
            (ServerPackets::PartyChat, 0x786),
            (ServerPackets::ClanChat, 0x787),
            (ServerPackets::WorldShoutChat, 0x78a),
        ] {
            for expected_role in [None, Some(StaffRole::Admin), Some(StaffRole::Support)] {
                let packet = Packet::from(&PacketServerNamedChat {
                    command,
                    name: "Rose",
                    text: "Salut 🌹",
                    staff_role: expected_role,
                });
                assert_eq!(packet.command, opcode);
                let decoded = decode_server(&packet).unwrap();
                if expected_role.is_none() && matches!(opcode, 0x784 | 0x785) {
                    assert!(decoded.is_none(), "plain messages use the original decoder");
                    continue;
                }
                let message = decoded.unwrap();
                assert!(is_message(&message));
                let ServerMessage::PlayerChat {
                    channel,
                    name,
                    text,
                    staff_role,
                } = message
                else {
                    panic!("expected a player chat message, got {message:?}");
                };
                assert!(matches!(
                    (opcode, channel),
                    (0x784, PlayerChatChannel::Whisper)
                        | (0x785, PlayerChatChannel::Shout)
                        | (0x786, PlayerChatChannel::Party)
                        | (0x787, PlayerChatChannel::Clan)
                        | (0x78a, PlayerChatChannel::WorldShout)
                ));
                assert_eq!(
                    (name.as_str(), text.as_str(), staff_role),
                    ("Rose", "Salut 🌹", expected_role)
                );
            }
        }
        for data in [b"Rose\0Salut\0\x03".as_slice(), b"Rose\0Salut\0\x01\0"] {
            let unknown_badge = Packet {
                command: 0x786,
                data: data.into(),
            };
            assert!(matches!(
                decode_server(&unknown_badge).unwrap(),
                Some(ServerMessage::PlayerChat {
                    staff_role: None,
                    ..
                })
            ));
        }
    }

    #[test]
    fn discord_chat_keeps_its_layout_and_discards_private_payloads() {
        let named = |name, text, staff_role| {
            Packet::from(&PacketServerNamedChat {
                command: ServerPackets::DiscordChat,
                name,
                text,
                staff_role,
            })
        };
        let public = named("Rose", "Salut 🌹", None);
        assert_eq!(public.command, 0x7f3);
        let message = decode_server(&public).unwrap().unwrap();
        assert!(is_message(&message));
        assert!(matches!(message, ServerMessage::DiscordChat { name, text }
            if name == "Rose" && text == "Salut 🌹"));
        for packet in [
            named("", "private payload", None),
            named("Rose", "", None),
            named("Rose", "unexpected suffix", Some(StaffRole::Support)),
        ] {
            assert!(decode_server(&packet).unwrap().is_none());
        }
        assert!(!is_message(&ServerMessage::DiscordLinkCode {
            code: String::new()
        }));
        let discord = encode_client(&ClientMessage::DiscordChat {
            text: "Salut 🌹".into(),
        })
        .unwrap();
        assert_eq!(discord.command, 0x7f3);
        assert_eq!(
            PacketClientDiscordChat::try_from(&discord).unwrap().text,
            "Salut 🌹"
        );
    }

    #[test]
    fn friends_reply_refreshes_and_friend_chat_is_separate_from_whisper() {
        let mut state = SocialUi::default();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        state.start_session(&tx);
        let request = ServerMessage::FriendRequest {
            requester_name: "Rose".into(),
        };
        assert!(state.receive(&request).is_some());
        assert!(state.receive(&request).is_none());
        state.act(FriendAction::Reply("Rose".into(), true), &tx, None);
        assert!(matches!(
            rx.try_recv(),
            Ok(ClientMessage::FriendRequestReply { accepted: true, .. })
        ));
        assert!(state.requests.is_empty() && state.refresh);
        state.receive(&ServerMessage::FriendList {
            friends: vec![FriendInfo {
                name: "Rose".into(),
                online: false,
            }],
        });
        state.receive(&ServerMessage::FriendStatusChanged {
            name: "Rose".into(),
            online: true,
        });
        assert!(state.friends[0].online);

        state.receive(&ServerMessage::Whisper {
            from: "Rose".into(),
            text: "Ordinary whisper".into(),
        });
        assert!(state.conversations.is_empty());
        state.receive(&ServerMessage::FriendMessage {
            from: "Rose".into(),
            text: "Bonjour".into(),
        });
        let conversation = state.conversations.get_mut("Rose").unwrap();
        assert!(conversation.open);
        conversation.draft = " Salut ".into();
        conversation.send("Rose", &tx);
        assert!(
            matches!(rx.try_recv(), Ok(ClientMessage::FriendMessage { target_name, text }) if target_name == "Rose" && text == "Salut")
        );
        assert_eq!(conversation.lines.back(), Some(&(true, "Salut".into())));
        conversation.open = false;
        state.act(FriendAction::Chat("Rose".into()), &tx, None);
        assert!(state.conversations["Rose"].open);
        assert_eq!(state.conversations["Rose"].lines.len(), 2);

        state.act(FriendAction::ConfirmRemove("Rose".into()), &tx, None);
        state.act(FriendAction::Remove("Rose".into()), &tx, None);
        assert!(
            matches!(rx.try_recv(), Ok(ClientMessage::FriendRemove { friend_name }) if friend_name == "Rose")
        );
        assert!(state.friends.is_empty());
        assert!(!state.conversations["Rose"].open);
        let (new_tx, _new_rx) = tokio::sync::mpsc::unbounded_channel();
        state.start_session(&new_tx);
        assert!(state.conversations.is_empty());
    }

    #[test]
    fn friend_requests_validate_name_and_dont_drop_a_reply_if_disconnected() {
        assert!(validate_friend_name("Rose2", Some("Other")).is_ok());
        for name in ["Ro", "Rosé", "Rose Name", "Rose-"] {
            assert!(validate_friend_name(name, None).is_err());
        }
        assert!(validate_friend_name("Rose", Some("rOsE")).is_err());
        let mut state = SocialUi::default();
        state.requests.insert("Rose".into());
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        drop(rx);
        state.act(FriendAction::Reply("Rose".into(), false), &tx, None);
        assert!(state.requests.contains("Rose"));
    }
}
