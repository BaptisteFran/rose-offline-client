use std::fmt::Write;

use crate::rmlui::{push_escaped_text, Panel};

use super::{
    dungeon_name, duration_text, egui, ranking_date, send_ranking_request, DungeonRankingEntry,
    DungeonUi, GameConnection, RankingView, RmlUiPort, UiStateDragAndDrop, UiStateWindows,
};

#[derive(Default)]
pub(super) struct Presentation {
    shown: bool,
    armed: bool,
}

#[derive(Debug, PartialEq, Eq)]
enum Action {
    Close,
    Refresh,
}

impl Presentation {
    fn activation(
        &mut self,
        was_visible: bool,
        blocked: bool,
        primary_in_flight: bool,
        clicks: &[String],
    ) -> Option<Action> {
        // Presentation belongs to a single RankingView, even when reopening the same dungeon.
        // After a transition, wait out the release from any press on the old view.
        let was_armed = was_visible && self.armed;
        self.armed = !blocked && (was_armed || !primary_in_flight);
        if blocked || !was_armed {
            return None;
        }
        clicks.iter().find_map(|id| match id.as_str() {
            "dungeon-leaderboard-close" => Some(Action::Close),
            "dungeon-leaderboard-refresh" => Some(Action::Refresh),
            _ => None,
        })
    }
}

impl DungeonUi {
    pub(super) fn draw_rml_leaderboard(
        &mut self,
        ctx: &egui::Context,
        port: Option<&mut RmlUiPort>,
        dnd: Option<&UiStateDragAndDrop>,
        windows: &UiStateWindows,
        connection: &GameConnection,
    ) -> bool {
        let Some(port) = port else {
            if let Some(view) = &mut self.ranking {
                view.presentation = Presentation::default();
            }
            return false;
        };
        let visible =
            port.dungeon_leaderboard.ready && self.ranking.is_some() && !windows.menu_open;
        let blocked = visible && self.rml_actions_blocked(ctx, port, dnd, windows);
        let panel = &mut port.dungeon_leaderboard;
        let was_visible = std::mem::replace(&mut panel.visible, visible);
        let clicks = panel.take_clicks();
        let Some(view) = &mut self.ranking else {
            return panel.ready;
        };
        if !panel.ready {
            view.presentation = Presentation::default();
            return false;
        }
        if !visible {
            view.presentation.armed = false;
            return true;
        }

        let primary_in_flight = ctx.input(|input| {
            input.pointer.primary_down()
                || input.pointer.button_released(egui::PointerButton::Primary)
        });
        match view
            .presentation
            .activation(was_visible, blocked, primary_in_flight, &clicks)
        {
            Some(Action::Close) => {
                panel.visible = false;
                self.ranking = None;
                return true;
            }
            Some(Action::Refresh) => {
                send_ranking_request(connection, view.dungeon_id);
            }
            None => {}
        }
        if !view.presentation.shown {
            panel.raise_requested = true;
            view.presentation.shown = true;
        }
        let catalog = self.catalog.as_deref().unwrap_or_default();
        render(panel, view, &dungeon_name(catalog, view.dungeon_id));
        true
    }
}

fn render(panel: &mut Panel, view: &RankingView, name: &str) {
    let entries = view.entries.as_deref();
    panel.set_text("dungeon-leaderboard-name", name);
    panel.set_class(
        "dungeon-leaderboard-header",
        "progression-hidden",
        entries.is_none_or(|entries| entries.is_empty()),
    );
    panel.set_markup("dungeon-leaderboard-results", rows_markup(entries));
}

fn rows_markup(entries: Option<&[DungeonRankingEntry]>) -> String {
    let entries = match entries {
        None => {
            return r#"<div class="progression-empty">Waiting for the leaderboard…</div>"#.into()
        }
        Some([]) => return r#"<div class="progression-empty">No runs recorded.</div>"#.into(),
        Some(entries) => entries,
    };
    let mut markup = String::new();
    for (index, entry) in entries.iter().enumerate() {
        let rank = index + 1;
        let top = if rank <= 3 { " top" } else { "" };
        let time = duration_text(entry.duration_secs.into());
        let _ = write!(
            markup,
            r#"<div class="leaderboard-row{top}">
                <div class="leaderboard-rank">#{rank}</div>
                <div class="leaderboard-time"><span class="leaderboard-label">Time:</span> {time}</div>
                <div class="leaderboard-deaths"><span class="leaderboard-label">Deaths:</span> {deaths}</div>
                <div class="leaderboard-size"><span class="leaderboard-label">Size:</span> {size}</div>
                <div class="leaderboard-group"><span class="leaderboard-label">Group:</span> "#,
            deaths = entry.deaths,
            size = entry.party_size,
        );
        if entry.members.is_empty() {
            markup.push('—');
        } else {
            push_escaped_text(&mut markup, &entry.members);
        }
        let date = ranking_date(entry.completed_unix);
        let _ = write!(
            markup,
            r#"</div>
                <div class="leaderboard-date"><span class="leaderboard-label">Date (UTC):</span> {date}</div>
            </div>"#,
            date = date.as_deref().unwrap_or("—"),
        );
    }
    markup
}

#[cfg(test)]
mod tests {
    use super::super::{ClientMessage, DungeonClientRequest};
    use super::*;

    #[test]
    fn reopening_the_same_dungeon_ignores_actions_on_the_old_view() {
        let (client_message_tx, mut outgoing) = tokio::sync::mpsc::unbounded_channel();
        let connection = GameConnection {
            client_message_tx,
            server_message_rx: crossbeam_channel::never(),
        };
        let mut state = DungeonUi::default();
        let refresh = ["dungeon-leaderboard-refresh".into()];
        let close = ["dungeon-leaderboard-close".into()];

        assert!(state.request_ranking(&connection, 7));
        let presentation = &mut state.ranking.as_mut().unwrap().presentation;
        assert_eq!(presentation.activation(false, false, false, &refresh), None);
        assert_eq!(
            presentation.activation(true, false, false, &refresh),
            Some(Action::Refresh)
        );

        assert!(state.request_ranking(&connection, 7));
        for _ in 0..2 {
            assert!(matches!(
                outgoing.try_recv(),
                Ok(ClientMessage::Dungeon(
                    DungeonClientRequest::RankingRequest { dungeon_id: 7 }
                ))
            ));
        }
        let presentation = &mut state.ranking.as_mut().unwrap().presentation;
        assert_eq!(presentation.activation(true, false, true, &refresh), None);
        assert_eq!(presentation.activation(true, false, true, &close), None);
        assert_eq!(presentation.activation(true, false, false, &close), None);
        assert_eq!(
            presentation.activation(true, false, true, &close),
            Some(Action::Close)
        );
    }

    #[test]
    fn blocked_actions_do_not_carry_into_an_unblocked_view() {
        let mut presentation = Presentation::default();
        let clicks = [
            "dungeon-leaderboard-titlebar".into(),
            "dungeon-leaderboard-refresh".into(),
            "dungeon-leaderboard-close".into(),
        ];
        assert_eq!(presentation.activation(false, false, false, &[]), None);
        assert_eq!(presentation.activation(true, true, false, &clicks), None);
        assert_eq!(presentation.activation(true, false, true, &clicks), None);
        assert_eq!(presentation.activation(true, false, false, &clicks), None);
        assert_eq!(
            presentation.activation(true, false, true, &clicks),
            Some(Action::Refresh)
        );
    }

    #[test]
    fn rows_keep_server_order_and_escape_group_names() {
        let entries = [
            DungeonRankingEntry {
                duration_secs: 3_661,
                deaths: 12,
                party_size: 3,
                members: r#"A <B>, C & D, "{{E}}""#.into(),
                completed_unix: 1_704_067_200,
            },
            DungeonRankingEntry {
                duration_secs: 65,
                deaths: 0,
                party_size: 1,
                members: "Solo".into(),
                completed_unix: 0,
            },
        ];
        let markup = rows_markup(Some(&entries));
        assert!(markup.contains(r#"class="leaderboard-rank">#1</div>"#));
        assert!(markup.contains(r#"class="leaderboard-rank">#2</div>"#));
        assert!(markup.find("1:01:01").unwrap() < markup.find("01:05").unwrap());
        assert!(markup.contains("Deaths:</span> 12"));
        assert!(markup.contains("Size:</span> 3"));
        assert!(markup.contains(
            "Group:</span> A &lt;B&gt;, C &amp; D, &quot;&#123;&#123;E&#125;&#125;&quot;"
        ));
        assert!(markup.contains("Date (UTC):</span> 2024-01-01"));
        assert!(markup.contains("Date (UTC):</span> —"));
        assert!(rows_markup(None).contains("Waiting for the leaderboard"));
        assert!(rows_markup(Some(&[])).contains("No runs recorded"));
    }
}
