use std::fmt::Write;

use crate::rmlui::{edit_in_box, push_escaped_text, Panel};

use super::{editor_enter, egui, ClientMessage, FriendAction, SocialUi, UnboundedSender};

pub(super) const NAME_EDITOR: &str = "friends-name-editor";
const NAME_VALUE: &str = "friends-name-value";
const CONTROLS: &str = "friends-controls";

pub(super) fn blur_name(ctx: &egui::Context) {
    ctx.memory_mut(|memory| memory.surrender_focus(egui::Id::new(NAME_EDITOR)));
}

pub(super) fn hide(panel: &mut Panel) {
    panel.visible = false;
    panel.take_clicks();
}

pub(super) fn draw(
    ctx: &egui::Context,
    panel: &mut Panel,
    state: &mut SocialUi,
    open: &mut bool,
    tx: &UnboundedSender<ClientMessage>,
    own_name: Option<&str>,
    enabled: bool,
) {
    let enabled = enabled && panel.visible;
    panel.visible = true;
    let clicks = panel.take_clicks();
    let clicks = if enabled { clicks.as_slice() } else { &[] };
    if clicks.iter().any(|id| id == "friends-close") {
        *open = false;
        hide(panel);
        blur_name(ctx);
        return;
    }

    let (editing, enter) = draw_name(
        ctx,
        panel,
        &mut state.add_name,
        enabled,
        clicks.iter().any(|id| id == NAME_EDITOR),
    );
    if let Some(action) = clicks
        .iter()
        .find_map(|id| action_for_id(id))
        .or_else(|| enter.then_some(FriendAction::Request))
    {
        state.act(action, tx, own_name);
    }

    panel.set_class(NAME_EDITOR, "friends-focused", editing);
    hidden(panel, NAME_VALUE, editing);
    panel.set_class(NAME_VALUE, "friends-placeholder", state.add_name.is_empty());
    panel.set_text(
        NAME_VALUE,
        if state.add_name.is_empty() {
            "Player name"
        } else {
            state.add_name.as_str()
        },
    );
    panel.set_text("friends-count", state.count_summary());
    hidden(panel, "friends-feedback", state.feedback.is_none());
    panel.set_text("friends-feedback", state.feedback.as_deref().unwrap_or(""));
    hidden(
        panel,
        "friends-confirmation",
        state.confirm_remove.is_none(),
    );
    panel.set_markup(
        "friends-confirmation",
        state
            .confirm_remove
            .as_deref()
            .map_or_else(String::new, confirmation_markup),
    );
    hidden(panel, "friends-requests-section", state.requests.is_empty());
    panel.set_markup("friends-requests", requests_markup(state));
    hidden(
        panel,
        "friends-empty",
        state.loaded && !state.friends.is_empty(),
    );
    panel.set_text(
        "friends-empty",
        if state.loaded {
            "No friends yet."
        } else {
            "Waiting for the friend list…"
        },
    );
    panel.set_markup("friends-members", members_markup(state));
}

fn hidden(panel: &mut Panel, id: &str, hidden: bool) {
    panel.set_class(id, "progression-hidden", hidden);
}

fn draw_name(
    ctx: &egui::Context,
    panel: &Panel,
    name: &mut String,
    enabled: bool,
    clicked: bool,
) -> (bool, bool) {
    let id = egui::Id::new(NAME_EDITOR);
    let Some(rect) = panel.rect(NAME_EDITOR).filter(|rect| {
        enabled
            && rect.width() >= 30.0
            && panel.scrolled_hit_rect(NAME_EDITOR, CONTROLS) == Some(*rect)
            && ctx.screen_rect().contains_rect(*rect)
            && !ctx
                .layer_id_at(rect.center())
                .is_some_and(|layer| layer.order > egui::Order::Background)
    }) else {
        blur_name(ctx);
        return (false, false);
    };
    if ctx.input(|input| input.pointer.any_pressed())
        && !ctx
            .pointer_latest_pos()
            .is_some_and(|pos| rect.contains(pos))
    {
        blur_name(ctx);
    } else if clicked {
        // RmlUi owns the initial press; don't put an idle egui hit layer over
        // the field where it could intercept a different RmlUi window.
        ctx.memory_mut(|memory| memory.request_focus(id));
    }
    if !ctx.memory(|memory| memory.has_focus(id)) {
        return (false, false);
    }
    let enter = editor_enter(ctx, id);
    let response = edit_in_box(
        ctx,
        id,
        rect,
        true,
        egui::TextEdit::singleline(name).hint_text("Player name"),
    );
    let focused = response.has_focus();
    (focused, focused && enter)
}

// The runtime queues clicks from the old document before replacing rows. IDs
// therefore encode the exact target, never the current sorted row index. The
// social model rechecks membership and the active confirmation at dispatch.
fn name_key(name: &str) -> String {
    let mut key = String::with_capacity(name.len() * 2);
    for byte in name.bytes() {
        let _ = write!(key, "{byte:02x}");
    }
    key
}

fn name_from_key(key: &str) -> Option<String> {
    let pairs = key.as_bytes().chunks_exact(2);
    if !pairs.remainder().is_empty() {
        return None;
    }
    let bytes = pairs
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok())
        .collect::<Option<Vec<_>>>()?;
    String::from_utf8(bytes).ok()
}

fn action_for_id(id: &str) -> Option<FriendAction> {
    match id {
        "friends-refresh" => return Some(FriendAction::Refresh),
        "friends-add" => return Some(FriendAction::Request),
        _ => {}
    }
    let (verb, key) = id.strip_prefix("friends-")?.split_once('-')?;
    let name = name_from_key(key)?;
    Some(match verb {
        "accept" => FriendAction::Reply(name, true),
        "decline" => FriendAction::Reply(name, false),
        "message" => FriendAction::Chat(name),
        "remove" => FriendAction::ConfirmRemove(name),
        "confirm" => FriendAction::Remove(name),
        "cancel" => FriendAction::CancelRemove(name),
        _ => return None,
    })
}

fn button(markup: &mut String, verb: &str, key: &str, label: &str) {
    let _ = write!(
        markup,
        "<button id=\"friends-{verb}-{key}\" class=\"progression-button friends-action\"><span>{label}</span></button>"
    );
}

fn confirmation_markup(name: &str) -> String {
    let mut markup = String::from("<div>Remove ");
    push_escaped_text(&mut markup, name);
    markup.push_str(" from your friend list?</div><div class=\"friends-actions\">");
    let key = name_key(name);
    button(&mut markup, "confirm", &key, "Confirm");
    button(&mut markup, "cancel", &key, "Cancel");
    markup.push_str("</div>");
    markup
}

fn requests_markup(state: &SocialUi) -> String {
    let mut markup = String::new();
    for name in &state.requests {
        markup.push_str("<div class=\"friends-row\"><div class=\"friends-name\">");
        push_escaped_text(&mut markup, name);
        markup.push_str("</div><div class=\"friends-actions\">");
        let key = name_key(name);
        button(&mut markup, "accept", &key, "Accept");
        button(&mut markup, "decline", &key, "Decline");
        markup.push_str("</div></div>");
    }
    markup
}

fn members_markup(state: &SocialUi) -> String {
    let mut markup = String::new();
    for friend in &state.friends {
        markup.push_str("<div class=\"friends-row\">");
        markup.push_str(if friend.online {
            "<div class=\"friends-status friends-online\">Online</div>"
        } else {
            "<div class=\"friends-status\">Offline</div>"
        });
        markup.push_str("<div class=\"friends-name\">");
        push_escaped_text(&mut markup, &friend.name);
        markup.push_str("</div><div class=\"friends-actions\">");
        let key = name_key(&friend.name);
        button(&mut markup, "message", &key, "Message");
        button(&mut markup, "remove", &key, "Remove");
        markup.push_str("</div></div>");
    }
    markup
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rosebrowser_features::social::{FriendInfo, ServerMessage};

    fn friends(names: &[(&str, bool)]) -> ServerMessage {
        ServerMessage::FriendList {
            friends: names
                .iter()
                .map(|&(name, online)| FriendInfo {
                    name: name.into(),
                    online,
                })
                .collect(),
        }
    }

    fn click(state: &mut SocialUi, tx: &UnboundedSender<ClientMessage>, verb: &str, name: &str) {
        let id = format!("friends-{verb}-{}", name_key(name));
        state.act(action_for_id(&id).unwrap(), tx, None);
    }

    #[test]
    fn queued_message_stays_bound_to_the_friend_when_status_reorders_the_list() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut state = SocialUi::default();
        state.receive(&friends(&[("Rose", true), ("Iris", false)]));
        assert_eq!(state.friends[0].name, "Rose");
        let id = format!("friends-message-{}", name_key("Rose"));
        assert!(members_markup(&state).contains(&id));
        state.receive(&ServerMessage::FriendStatusChanged {
            name: "Iris".into(),
            online: true,
        });
        assert_eq!(state.friends[0].name, "Iris");
        state.act(action_for_id(&id).unwrap(), &tx, None);
        assert!(state.conversations["Rose"].open);
        assert!(!state.conversations.contains_key("Iris"));

        state.receive(&ServerMessage::FriendRemoved {
            name: "Rose".into(),
        });
        state.act(action_for_id(&id).unwrap(), &tx, None);
        assert!(!state.conversations["Rose"].open);
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn stale_confirmation_never_removes_or_cancels_the_replacement_target() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut state = SocialUi::default();
        state.receive(&friends(&[("Rose", true), ("Iris", false)]));
        click(&mut state, &tx, "remove", "Rose");
        state.receive(&friends(&[("Iris", false)]));
        assert!(state.confirm_remove.is_none());
        click(&mut state, &tx, "remove", "Iris");
        click(&mut state, &tx, "confirm", "Rose");
        click(&mut state, &tx, "cancel", "Rose");
        assert_eq!(state.confirm_remove.as_deref(), Some("Iris"));
        assert!(rx.try_recv().is_err());
        click(&mut state, &tx, "confirm", "Iris");
        assert!(
            matches!(rx.try_recv(), Ok(ClientMessage::FriendRemove { friend_name }) if friend_name == "Iris")
        );
    }

    #[test]
    fn request_buttons_escape_names_and_cannot_answer_a_replacement_row() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut state = SocialUi::default();
        let name = "Rø<&\"'{{ose}}>";
        state.receive(&ServerMessage::FriendRequest {
            requester_name: name.into(),
        });
        let markup = requests_markup(&state);
        assert!(markup.contains("Rø&lt;&amp;&quot;&#39;&#123;&#123;ose&#125;&#125;&gt;"));
        assert!(!markup.contains(name));
        assert!(confirmation_markup(name).contains("&lt;&amp;"));
        for verb in ["accept", "decline"] {
            assert!(markup.contains(&format!("id=\"friends-{verb}-{}\"", name_key(name))));
        }
        click(&mut state, &tx, "decline", name);
        assert!(
            matches!(rx.try_recv(), Ok(ClientMessage::FriendRequestReply { requester_name, accepted: false }) if requester_name == name)
        );
        state.receive(&ServerMessage::FriendRequest {
            requester_name: "Iris".into(),
        });
        click(&mut state, &tx, "accept", name);
        assert!(state.requests.contains("Iris"));
        assert!(rx.try_recv().is_err());
    }
}
