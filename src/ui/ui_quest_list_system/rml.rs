use std::fmt::Write;

use bevy::prelude::Entity;
use bevy_egui::egui;
use rose_game_common::components::{ActiveQuest, Inventory, QuestState};

use super::{
    active_slots, objective_lines, quest_descriptions, quest_name, quest_timer, QuestSlot,
    UiQuestListState,
};
use crate::{
    resources::{GameData, UiResources, WorldTime},
    rmlui::{push_escaped_text, Panel, RmlUiPort},
    ui::{tooltips::PlayerTooltipQueryItem, ui_add_item_tooltip, DragAndDropSlot},
};

const CLOSE: &str = "quests-close";
const TOGGLE_TRACKER: &str = "quests-toggle-tracker";
const ABANDON: &str = "quests-abandon";
const SELECT_PREFIX: &str = "quests-select-";
const TRACK_PREFIX: &str = "quests-track-";
const LIST: &str = "quests-list";
const ITEMS_SCROLL: &str = "quests-items-scroll";

#[derive(Clone, Copy)]
pub(super) struct PresentedJournal {
    player: Entity,
    selected: Option<QuestSlot>,
}

pub(super) fn hide(port: Option<&mut RmlUiPort>, state: &mut UiQuestListState) {
    state.presented_journal = None;
    if let Some(port) = port {
        port.quest_list.visible = false;
        port.quest_list.take_clicks();
    }
}

fn row_id(prefix: &str, slot: QuestSlot) -> String {
    format!("{prefix}{}-{}", slot.index, slot.quest_id)
}

fn clicked_slot(click: &str, prefix: &str, quests: &QuestState) -> Option<QuestSlot> {
    click.strip_prefix(prefix)?;
    active_slots(quests).find(|&slot| row_id(prefix, slot) == click)
}

fn apply_clicks(
    clicks: Vec<String>,
    state: &mut UiQuestListState,
    quests: &QuestState,
    open: &mut bool,
    tracker_enabled: &mut bool,
    shown_selection: Option<QuestSlot>,
    connected: bool,
) -> Option<QuestSlot> {
    for id in clicks {
        match id.as_str() {
            CLOSE => {
                *open = false;
                break;
            }
            TOGGLE_TRACKER => *tracker_enabled = !*tracker_enabled,
            ABANDON => {
                // The button belongs to the detail that was visible, not a new
                // selection from the tracker, another click, or a replaced slot.
                if let Some(slot) = shown_selection.filter(|&slot| {
                    connected && state.selected == Some(slot) && slot.get(quests).is_some()
                }) {
                    // The confirmation is modal. Drop any remaining clicks behind it.
                    return Some(slot);
                }
            }
            id => {
                if let Some(slot) = clicked_slot(id, SELECT_PREFIX, quests) {
                    state.selected = Some(slot);
                } else if let Some(slot) = clicked_slot(id, TRACK_PREFIX, quests) {
                    let tracked = state.tracked.contains(&slot.quest_id);
                    state.set_tracked(slot.quest_id, !tracked);
                }
            }
        }
    }
    None
}

fn draw_rows(
    ctx: &egui::Context,
    panel: &mut Panel,
    state: &UiQuestListState,
    quests: &QuestState,
    game_data: &GameData,
    show_tips: bool,
) {
    let mut markup = String::new();
    let mut track_boxes = Vec::new();
    for slot in active_slots(quests) {
        let select = row_id(SELECT_PREFIX, slot);
        let track = row_id(TRACK_PREFIX, slot);
        let name = format!("{select}-name");
        let _ = write!(
            markup,
            r#"<div class="quests-row"><button id="{select}" class="quests-select"><span id="{name}"/></button><button id="{track}" class="progression-button quests-track" aria-label="Follow this quest"><span class="quests-tick">✓</span></button></div>"#
        );
        panel.set_text(
            name,
            quest_name(&game_data.quests, slot.quest_id).into_owned(),
        );
        panel.set_class(&select, "active", state.selected == Some(slot));
        panel.set_class(&track, "checked", state.tracked.contains(&slot.quest_id));
        let can_toggle = state.can_toggle_tracking(slot.quest_id);
        panel.set_class(&track, "disabled", !can_toggle);
        if show_tips && panel.hovered_in_scroll(ctx, &track, LIST) {
            egui::show_tooltip_at_pointer(ctx, egui::Id::new(&track), |ui| {
                ui.label(if can_toggle {
                    "Follow this quest"
                } else {
                    "You can follow up to four quests."
                });
            });
        }
        track_boxes.push(track);
    }
    let count = track_boxes.len();
    panel.set_text(
        "quests-count",
        format!("Quests {count} / {}", quests.active_quests.len()),
    );
    panel.set_class(LIST, "quests-list-empty", count == 0);
    panel.set_class("quests-empty", "progression-hidden", count != 0);
    panel.set_structure("quests-rows", markup, track_boxes);
}

#[allow(clippy::too_many_arguments)]
fn draw_details(
    ctx: &egui::Context,
    panel: &mut Panel,
    state: &mut UiQuestListState,
    quest: &ActiveQuest,
    inventory: Option<&Inventory>,
    game_data: &GameData,
    ui_resources: &UiResources,
    world_time: &WorldTime,
    player_tooltip: Option<&PlayerTooltipQueryItem>,
    show_tips: bool,
) {
    panel.set_text(
        "quests-name",
        quest_name(&game_data.quests, quest.quest_id).into_owned(),
    );
    panel.set_text(
        "quests-timer",
        quest_timer(quest, world_time, game_data.client_strings.timeout).unwrap_or_default(),
    );

    let mut description = String::new();
    for text in quest_descriptions(&game_data.quests, quest.quest_id) {
        description.push_str(r#"<div class="quests-paragraph">"#);
        push_escaped_text(&mut description, &text);
        description.push_str("</div>");
    }
    panel.set_markup("quests-description", description);

    let mut objectives = String::new();
    for (line, done) in objective_lines(&mut state.objectives, quest, inventory, game_data) {
        objectives.push_str(if done {
            r#"<div class="quests-objective done">"#
        } else {
            r#"<div class="quests-objective">"#
        });
        push_escaped_text(&mut objectives, &line);
        objectives.push_str("</div>");
    }
    panel.set_class(
        "quests-objectives-title",
        "progression-hidden",
        objectives.is_empty(),
    );
    panel.set_markup("quests-objectives", objectives);

    let mut items = quest.items.iter().flatten();
    for index in 1..=quest.items.len() {
        let id = format!("quests-item-{index}");
        let item = items.next();
        panel.set_slot(
            format!("{id}-art"),
            DragAndDropSlot::item_visual(item, None, game_data, ui_resources),
        );
        if let Some(item) =
            item.filter(|_| show_tips && panel.hovered_in_scroll(ctx, &id, ITEMS_SCROLL))
        {
            egui::show_tooltip_at_pointer(ctx, egui::Id::new(&id), |ui| {
                ui_add_item_tooltip(ui, game_data, player_tooltip, item);
            });
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn show(
    ctx: &egui::Context,
    panel: &mut Panel,
    state: &mut UiQuestListState,
    open: &mut bool,
    tracker_enabled: &mut bool,
    enabled: bool,
    connected: bool,
    player: Entity,
    quests: &QuestState,
    inventory: Option<&Inventory>,
    game_data: &GameData,
    ui_resources: &UiResources,
    world_time: &WorldTime,
    player_tooltip: Option<&PlayerTooltipQueryItem>,
) -> Option<QuestSlot> {
    let clicks = panel.take_clicks();
    let presented = state
        .presented_journal
        .take()
        .filter(|shown| panel.visible && shown.player == player);
    let abandon = if *open && enabled {
        presented.and_then(|shown| {
            apply_clicks(
                clicks,
                state,
                quests,
                open,
                tracker_enabled,
                shown.selected,
                connected,
            )
        })
    } else {
        None
    };
    panel.visible = *open;
    if !panel.visible {
        return None;
    }

    let show_tips = enabled && abandon.is_none() && !ctx.input(|input| input.pointer.any_down());
    if show_tips && panel.hovered() == Some(TOGGLE_TRACKER) {
        egui::show_tooltip_at_pointer(ctx, egui::Id::new(TOGGLE_TRACKER), |ui| {
            ui.label("Without a selection, follows the first four active quests.");
        });
    }
    panel.set_class(TOGGLE_TRACKER, "checked", *tracker_enabled);
    draw_rows(ctx, panel, state, quests, game_data, show_tips);

    let selected = state
        .selected
        .and_then(|slot| Some((slot, slot.get(quests)?)));
    state.presented_journal = Some(PresentedJournal {
        player,
        selected: selected.map(|(slot, _)| slot),
    });
    panel.set_class("quests-detail", "progression-hidden", selected.is_none());
    panel.set_class("quests-footer", "progression-hidden", selected.is_none());
    panel.set_class(ABANDON, "disabled", !connected);
    if let Some((slot, quest)) = selected {
        draw_details(
            ctx,
            panel,
            state,
            quest,
            inventory,
            game_data,
            ui_resources,
            world_time,
            player_tooltip,
            show_tips && presented.is_some_and(|shown| shown.selected == Some(slot)),
        );
    }
    abandon
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn row_actions_validate_identity_and_track_without_selecting() {
        let mut quests = QuestState::default();
        for (index, quest_id) in [(0, 10), (2, 20), (4, 30), (6, 40), (8, 50)] {
            quests.active_quests[index] = Some(ActiveQuest::new(quest_id, None));
        }
        let mut state = UiQuestListState::default();
        state.sync_quests(Entity::from_raw(1), &quests);
        let mut open = true;
        let mut tracker_enabled = false;
        let clicks = [
            "quests-select-02-20",
            "quests-track-8-51",
            "quests-track-0-10",
            "quests-track-2-20",
            "quests-track-4-30",
            "quests-track-6-40",
            "quests-track-8-50", // full
            "quests-track-2-20", // untrack even when full
            "quests-track-8-50",
        ];
        let shown = state.selected;
        assert_eq!(
            apply_clicks(
                clicks.map(String::from).to_vec(),
                &mut state,
                &quests,
                &mut open,
                &mut tracker_enabled,
                shown,
                true
            ),
            None
        );
        assert_eq!(state.selected, shown);
        assert_eq!(state.tracked, [10, 30, 40, 50]);
        assert!(!tracker_enabled);
        apply_clicks(
            vec!["quests-select-8-50".into(), TOGGLE_TRACKER.into()],
            &mut state,
            &quests,
            &mut open,
            &mut tracker_enabled,
            shown,
            true,
        );
        assert_eq!(
            state.selected,
            Some(QuestSlot {
                index: 8,
                quest_id: 50
            })
        );
        assert!(tracker_enabled);
    }

    #[test]
    fn abandon_requires_the_current_visible_selection_and_stops_the_batch() {
        let mut quests = QuestState::default();
        quests.active_quests[2] = Some(ActiveQuest::new(20, None));
        quests.active_quests[8] = Some(ActiveQuest::new(50, None));
        let first = QuestSlot {
            index: 2,
            quest_id: 20,
        };
        let second = QuestSlot {
            index: 8,
            quest_id: 50,
        };
        let mut state = UiQuestListState {
            selected: Some(first),
            ..Default::default()
        };
        let mut open = true;
        let mut tracker_enabled = false;
        let mut click = |ids: &[&str], shown, connected| {
            apply_clicks(
                ids.iter().map(|id| (*id).into()).collect(),
                &mut state,
                &quests,
                &mut open,
                &mut tracker_enabled,
                shown,
                connected,
            )
        };
        assert_eq!(click(&[ABANDON], Some(first), false), None);
        assert_eq!(
            click(&["quests-select-8-50", ABANDON], Some(first), true),
            None
        );
        assert_eq!(
            click(&[ABANDON, ABANDON, TOGGLE_TRACKER], Some(second), true),
            Some(second)
        );
        assert_eq!(click(&[CLOSE, ABANDON], Some(second), true), None);
        assert!(!open);
        assert!(!tracker_enabled);
        assert_eq!(
            quests.get_quest(second.index).unwrap().quest_id,
            second.quest_id
        );
    }
}
