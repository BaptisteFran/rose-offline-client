use std::{
    borrow::Cow,
    collections::{BTreeMap, HashMap, HashSet},
    path::Path,
    time::Duration,
};

use bevy::prelude::{Entity, EventWriter, Local, Query, Res, ResMut, With, World};
use bevy_egui::{egui, EguiContexts};
use rose_data::{
    DataDecoder, Item, ItemReference, QuestDatabase, QuestTrigger, WorldTicks, WORLD_TICK_DURATION,
};
use rose_file_readers::{QsdCondition, QsdConditionOperator, QsdItem, QsdReward};
use rose_game_common::{
    components::{ActiveQuest, Inventory, QuestState},
    messages::client::ClientMessage,
};

use super::ui_drag_and_drop_system::ui_modal_open;
use crate::{
    components::PlayerCharacter,
    events::MessageBoxEvent,
    resources::{GameConnection, GameData, UiResources, WorldTime},
    rmlui::{push_escaped_text, RmlUiPort},
    rosebrowser_features::TutorialUiState,
    save_config,
    ui::{
        rose_style::{button, panel},
        tooltips::{PlayerTooltipQuery, PlayerTooltipQueryItem},
        ui_add_item_tooltip, DragAndDropId, DragAndDropSlot, UiStateWindows,
    },
    Config,
};

#[cfg(feature = "rmlui")]
mod rml;

const TRACKED_QUEST_LIMIT: usize = 4;
const HUD_QUEST_TRACKER: &str = "hud-quest-tracker";
const HUD_QUEST_CLOSE: &str = "hud-quest-close";
const HUD_QUEST_ROWS: [[&str; 3]; TRACKED_QUEST_LIMIT] = [
    ["hud-quest-1", "hud-quest-1-title", "hud-quest-1-objectives"],
    ["hud-quest-2", "hud-quest-2-title", "hud-quest-2-objectives"],
    ["hud-quest-3", "hud-quest-3-title", "hud-quest-3-objectives"],
    ["hud-quest-4", "hud-quest-4-title", "hud-quest-4-objectives"],
];

fn hud_quest_row(id: &str) -> Option<usize> {
    HUD_QUEST_ROWS.iter().position(|ids| ids.contains(&id))
}

fn is_hud_quest_click(id: &str) -> bool {
    id == HUD_QUEST_CLOSE || hud_quest_row(id).is_some()
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct QuestSlot {
    index: usize,
    quest_id: usize,
}

impl QuestSlot {
    fn get(self, state: &QuestState) -> Option<&ActiveQuest> {
        state
            .get_quest(self.index)
            .filter(|quest| quest.quest_id == self.quest_id)
    }
}

fn active_slots(state: &QuestState) -> impl Iterator<Item = QuestSlot> + '_ {
    state
        .active_quests
        .iter()
        .enumerate()
        .filter_map(|(index, quest)| {
            let quest_id = quest.as_ref()?.quest_id;
            (quest_id != 0).then_some(QuestSlot { index, quest_id })
        })
}

#[derive(Default)]
pub struct UiQuestListState {
    player: Option<Entity>,
    selected: Option<QuestSlot>,
    tracked: Vec<usize>,

    hud_rows: [Option<QuestSlot>; TRACKED_QUEST_LIMIT],
    objectives: HashMap<usize, Vec<ItemObjective>>,
    #[cfg(feature = "rmlui")]
    presented_journal: Option<rml::PresentedJournal>,
}

impl UiQuestListState {
    fn sync_quests(&mut self, player: Entity, quests: &QuestState) {
        if self.player != Some(player) {
            self.player = Some(player);
            self.selected = None;
            self.tracked.clear();

            self.hud_rows.fill(None);
        }
        self.tracked
            .retain(|&id| quests.find_active_quest_index(id).is_some());
        self.selected = self
            .selected
            .filter(|slot| slot.get(quests).is_some())
            .or_else(|| active_slots(quests).next());
    }

    fn can_toggle_tracking(&self, quest_id: usize) -> bool {
        self.tracked.contains(&quest_id) || self.tracked.len() < TRACKED_QUEST_LIMIT
    }

    fn set_tracked(&mut self, quest_id: usize, tracked: bool) {
        if !tracked {
            self.tracked.retain(|&id| id != quest_id);
        } else if self.tracked.len() < TRACKED_QUEST_LIMIT && !self.tracked.contains(&quest_id) {
            self.tracked.push(quest_id);
        }
    }

    fn tracked_slots<'a>(&'a self, quests: &'a QuestState) -> impl Iterator<Item = QuestSlot> + 'a {
        active_slots(quests)
            .filter(|slot| self.tracked.is_empty() || self.tracked.contains(&slot.quest_id))
            .take(TRACKED_QUEST_LIMIT)
    }

    fn apply_hud_clicks(
        &mut self,
        tracker_enabled: &mut bool,
        clicks: Vec<String>,
        tracked: &[QuestSlot],
        quests: &QuestState,
    ) -> bool {
        if !*tracker_enabled || self.hud_rows.iter().all(Option::is_none) {
            return false;
        }
        let mut open_from_tracker = false;
        for id in clicks {
            if id == HUD_QUEST_CLOSE {
                *tracker_enabled = false;
                break;
            }
            let Some(row) = hud_quest_row(&id) else {
                continue;
            };
            // RmlUi clicked the last displayed row, not a row in the new projection.
            if let Some(slot) = self.hud_rows[row]
                .filter(|slot| tracked.get(row) == Some(slot) && slot.get(quests).is_some())
            {
                self.selected = Some(slot);
                open_from_tracker = true;
            }
        }
        open_from_tracker
    }
}

#[derive(Debug, PartialEq, Eq)]
struct ItemObjective {
    item: ItemReference,
    required: u32,
    exact: bool,
    finishes_on_next_kill: bool,
}

impl ItemObjective {
    fn progress(
        &self,
        quest: &ActiveQuest,
        inventory: Option<&Inventory>,
    ) -> Option<(u32, u32, bool)> {
        // Match the native QSD evaluator: it checks the first matching stack,
        // not an aggregate over stacks which the server would not accept.
        let item = if self.item.item_type.is_quest_item() {
            quest.find_item(self.item)
        } else {
            let inventory = inventory?;
            inventory
                .find_item(self.item)
                .and_then(|slot| inventory.get_item(slot))
        };
        let count = item.map_or(0, Item::get_quantity);
        Some(if self.finishes_on_next_kill {
            (
                count.min(self.required),
                self.required.saturating_add(1),
                false,
            )
        } else if self.exact {
            (count, self.required, count == self.required)
        } else {
            (
                count.min(self.required),
                self.required,
                count >= self.required,
            )
        })
    }
}

fn item_checks<'a>(
    decoder: &'a dyn DataDecoder,
    trigger: &'a QuestTrigger,
    quest_id: usize,
) -> impl Iterator<Item = (QsdItem, ItemReference, u32, QsdConditionOperator)> + 'a {
    let mut selected = false;
    trigger
        .conditions
        .iter()
        .filter_map(move |condition| match *condition {
            QsdCondition::SelectQuest { id } => {
                selected = id == quest_id;
                None
            }
            QsdCondition::QuestItem {
                item: Some(item),
                equipment_index,
                required_count,
                operator,
            } if selected
                && required_count > 0
                && equipment_index
                    .and_then(|index| decoder.decode_equipment_index(index.get()))
                    .is_none() =>
            {
                // Some catalog rows put the item type (e.g. 13) in equipment_index.
                // Only a *decoded* equipment slot means the item has to be worn.
                let reference = decoder.decode_item_reference(item.item_number, item.item_type)?;
                Some((item, reference, required_count, operator))
            }
            _ => None,
        })
}

fn leads_to_completion(
    quests: &QuestDatabase,
    decoder: &dyn DataDecoder,
    quest_id: usize,
    grant: &QuestTrigger,
    item: QsdItem,
    count: u32,
) -> bool {
    use QsdConditionOperator::GreaterThanEqual;

    if !grant.rewards.iter().any(|reward| {
        matches!(reward,
        QsdReward::AddItem { item: added, quantity: 1 } if *added == item)
    }) || grant
        .rewards
        .iter()
        .any(|reward| matches!(reward, QsdReward::Trigger { .. }))
    {
        return false;
    }

    let mut next = grant.next_trigger_name.as_deref();
    for _ in 0..16 {
        let Some(trigger) = next.and_then(|name| quests.get_trigger_by_name(name)) else {
            break;
        };
        if trigger
            .rewards
            .iter()
            .any(|reward| matches!(reward, QsdReward::RemoveSelectedQuest))
            && item_checks(decoder, trigger, quest_id).any(|(checked, _, required, op)| {
                checked == item && required == count && op == GreaterThanEqual
            })
        {
            return true;
        }
        next = trigger.next_trigger_name.as_deref();
    }
    false
}

fn scan_objectives(
    quests: &QuestDatabase,
    decoder: &dyn DataDecoder,
    quest_id: usize,
) -> Vec<ItemObjective> {
    use QsdConditionOperator::{Equals, GreaterThanEqual, LessThan};

    let mut objectives = BTreeMap::<_, ItemObjective>::new();
    let mut kill_checks = HashSet::new();
    for trigger in quests.triggers.values() {
        for (item, reference, required, op) in item_checks(decoder, trigger, quest_id) {
            let key = (item.item_type, item.item_number);
            if matches!(op, Equals | GreaterThanEqual) {
                let objective = objectives.entry(key).or_insert(ItemObjective {
                    item: reference,
                    required,
                    exact: op == Equals,
                    finishes_on_next_kill: false,
                });
                // The web tracker merges repeated checks for the same item. At
                // equal counts prefer an at-least check over an exact check.
                if required > objective.required
                    || (required == objective.required && op == GreaterThanEqual)
                {
                    objective.required = required;
                    objective.exact = op == Equals;
                }
            } else if op == LessThan
                && reference.item_type.is_quest_item()
                && leads_to_completion(quests, decoder, quest_id, trigger, item, required)
            {
                kill_checks.insert((key, required));
            }
        }
    }

    objectives
        .into_iter()
        .map(|(key, mut objective)| {
            // A successful grant ends this evaluation. The >= branch that removes
            // the quest runs on the following kill (e.g. 5051), not on the grant.
            objective.finishes_on_next_kill = kill_checks.contains(&(key, objective.required));
            objective
        })
        .collect()
}

fn quest_text(text: &str) -> Cow<'_, str> {
    lazy_static::lazy_static! {
        static ref TAG: regex::Regex = regex::Regex::new(r"(?i)\{(/?(?:fc|sf|b)(?:=[0-9]+)?|br)\}").unwrap();
    }
    TAG.replace_all(text, |capture: &regex::Captures| {
        if capture[1].eq_ignore_ascii_case("br") {
            "\n"
        } else {
            ""
        }
    })
}

fn quest_name(quests: &QuestDatabase, id: usize) -> Cow<'_, str> {
    quests
        .get_quest_data(id)
        .map(|data| quest_text(data.name.trim()))
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| format!("Quest #{id}").into())
}

fn quest_descriptions(quests: &QuestDatabase, id: usize) -> impl Iterator<Item = Cow<'_, str>> {
    quests
        .get_quest_data(id)
        .into_iter()
        .flat_map(|data| [&data.description, &data.start_message, &data.end_message])
        .filter(|text| !text.trim().is_empty())
        .map(|text| quest_text(text))
}

fn remaining_time(expires: WorldTicks, world: &WorldTime) -> Duration {
    let ticks = expires.0.saturating_sub(world.ticks.0);
    Duration::from_secs(ticks.saturating_mul(WORLD_TICK_DURATION.as_secs()))
        .saturating_sub(world.time_since_last_tick)
}

fn quest_timer(
    quest: &ActiveQuest,
    world: &WorldTime,
    timeout: &'static str,
) -> Option<Cow<'static, str>> {
    let remaining = remaining_time(quest.expire_time?, world);
    if remaining.is_zero() {
        return Some(
            if timeout.is_empty() {
                "Time expired"
            } else {
                timeout
            }
            .into(),
        );
    }
    let seconds = remaining.as_secs();
    Some(
        format!(
            "{:02}:{:02}:{:02}",
            seconds / 3600,
            seconds / 60 % 60,
            seconds % 60
        )
        .into(),
    )
}

fn show_quest_item_slot(
    ui: &mut egui::Ui,
    player_tooltip: Option<&PlayerTooltipQueryItem>,
    item: Option<&Item>,
    game_data: &GameData,
    ui_resources: &UiResources,
) {
    let mut dragged = None;
    let mut dropped = None;
    let response = ui.add(
        DragAndDropSlot::with_item(
            DragAndDropId::NotDraggable,
            item,
            None,
            game_data,
            ui_resources,
            |_| false,
            &mut dragged,
            &mut dropped,
            [40.0, 40.0],
        )
        .native(false),
    );
    if let Some(item) = item {
        response.on_hover_ui(|ui| ui_add_item_tooltip(ui, game_data, player_tooltip, item));
    }
}

fn objective_lines<'a>(
    cache: &'a mut HashMap<usize, Vec<ItemObjective>>,
    quest: &'a ActiveQuest,
    inventory: Option<&'a Inventory>,
    game_data: &'a GameData,
) -> impl Iterator<Item = (String, bool)> + 'a {
    let objectives = cache.entry(quest.quest_id).or_insert_with(|| {
        scan_objectives(
            &game_data.quests,
            game_data.data_decoder.as_ref(),
            quest.quest_id,
        )
    });
    objectives.iter().filter_map(move |objective| {
        let (have, goal, done) = objective.progress(quest, inventory)?;
        let name = game_data
            .items
            .get_base_item(objective.item)
            .map(|data| quest_text(&data.name))
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_else(|| {
                format!(
                    "Item {:?}:{}",
                    objective.item.item_type, objective.item.item_number
                )
                .into()
            });
        Some((format!("{name} {have}/{goal}"), done))
    })
}

fn show_objectives(
    ui: &mut egui::Ui,
    cache: &mut HashMap<usize, Vec<ItemObjective>>,
    quest: &ActiveQuest,
    inventory: Option<&Inventory>,
    game_data: &GameData,
) {
    for (text, done) in objective_lines(cache, quest, inventory, game_data) {
        let mut line = egui::RichText::new(text).small();
        if done {
            line = line.color(egui::Color32::LIGHT_GREEN);
        }
        ui.label(line);
    }
}

fn hud_objectives_markup(lines: impl IntoIterator<Item = (String, bool)>) -> String {
    let mut markup = String::new();
    for (text, done) in lines {
        markup.push_str(if done {
            r#"<div class="hud-quest-objective done">"#
        } else {
            r#"<div class="hud-quest-objective">"#
        });
        push_escaped_text(&mut markup, &text);
        markup.push_str("</div>");
    }
    markup
}

fn set_hud_tracker_visibility(port: &mut RmlUiPort, visible_rows: usize) {
    port.hud
        .set_class(HUD_QUEST_TRACKER, "hud-hidden", visible_rows == 0);
    for (row, [id, ..]) in HUD_QUEST_ROWS.into_iter().enumerate() {
        port.hud.set_class(id, "hud-hidden", row >= visible_rows);
    }
}

fn show_hud_tracker(
    port: &mut RmlUiPort,
    state: &mut UiQuestListState,
    tracked: &[QuestSlot],
    quests: &QuestState,
    inventory: Option<&Inventory>,
    game_data: &GameData,
) {
    state.hud_rows.fill(None);
    let mut visible_rows = 0;
    let entries = tracked
        .iter()
        .filter_map(|&slot| Some((slot, slot.get(quests)?)));
    for (row, ((slot, quest), [_, title, objectives])) in entries.zip(HUD_QUEST_ROWS).enumerate() {
        port.hud.set_text(
            title,
            quest_name(&game_data.quests, slot.quest_id).into_owned(),
        );
        port.hud.set_markup(
            objectives,
            hud_objectives_markup(objective_lines(
                &mut state.objectives,
                quest,
                inventory,
                game_data,
            )),
        );
        state.hud_rows[row] = Some(slot);
        visible_rows += 1;
    }
    set_hud_tracker_visibility(port, visible_rows);
}

fn save_tracker_visibility(config: &mut ResMut<Config>, enabled: bool) {
    if config.interface.quest_tracker_enabled != enabled {
        config.interface.quest_tracker_enabled = enabled;
        save_config(config, Path::new(&config.filesystem.config_path));
    }
}

fn abandon_message(player: Entity, slot: QuestSlot, name: &str) -> MessageBoxEvent {
    MessageBoxEvent::Show {
        message: format!("Abandon \"{name}\"?"),
        modal: true,
        ok: Some(Box::new(move |commands| {
            commands.add(move |world: &mut World| {
                // The slot may have changed while the message was open. Do not
                // abandon the replacement, or remove anything before the ack.
                if world
                    .get::<QuestState>(player)
                    .and_then(|quests| slot.get(quests))
                    .is_some()
                {
                    if let Some(connection) = world.get_resource::<GameConnection>() {
                        let _ = connection
                            .client_message_tx
                            .send(ClientMessage::QuestDelete {
                                slot: slot.index,
                                quest_id: slot.quest_id,
                            });
                    }
                }
            })
        })),
        cancel: Some(Box::new(|_| {})),
    }
}

pub fn ui_quest_list_system(
    mut ui_state: Local<UiQuestListState>,
    mut egui_context: EguiContexts,
    mut ui_state_windows: ResMut<UiStateWindows>,
    mut messages: EventWriter<MessageBoxEvent>,
    query_player: Query<(Entity, &QuestState, Option<&Inventory>), With<PlayerCharacter>>,
    query_player_tooltip: Query<PlayerTooltipQuery, With<PlayerCharacter>>,
    game_data: Res<GameData>,
    ui_resources: Res<UiResources>,
    world_time: Res<WorldTime>,
    connection: Option<Res<GameConnection>>,
    mut tutorial: Option<ResMut<TutorialUiState>>,
    mut rmlui: Option<ResMut<RmlUiPort>>,
    mut config: ResMut<Config>,
) {
    let state = &mut *ui_state;
    let hud_clicks = rmlui.as_deref_mut().map_or_else(Vec::new, |port| {
        port.hud.take_matching_clicks(is_hud_quest_click)
    });
    let hud_port = rmlui.as_deref_mut().filter(|port| port.hud.ready);
    let Ok((player, quests, inventory)) = query_player.get_single() else {
        state.hud_rows.fill(None);
        if let Some(port) = hud_port {
            set_hud_tracker_visibility(port, 0);
        }
        #[cfg(feature = "rmlui")]
        rml::hide(rmlui.as_deref_mut(), state);
        return;
    };
    let ctx = egui_context.ctx_mut();
    let screen = ctx.screen_rect();
    let enabled = !ui_modal_open(ctx, &ui_state_windows);
    state.sync_quests(player, quests);
    if let Some(tutorial) = tutorial.as_deref_mut() {
        tutorial.tracked_quest_for = (!state.tracked.is_empty()).then_some(player);
    }

    let tracked: Vec<_> = state.tracked_slots(quests).collect();
    let mut tracker_enabled = config.interface.quest_tracker_enabled;
    let mut open_from_tracker = false;
    if hud_port.is_none() {
        state.hud_rows.fill(None);
    }
    if let Some(port) = hud_port {
        if enabled && port.hud.visible && !port.native_pointer_blocked() {
            open_from_tracker =
                state.apply_hud_clicks(&mut tracker_enabled, hud_clicks, &tracked, quests);
        }
        let shown = if tracker_enabled {
            tracked.as_slice()
        } else {
            &[]
        };
        show_hud_tracker(port, state, shown, quests, inventory, &game_data);
    } else if tracker_enabled && !tracked.is_empty() {
        let id = egui::Id::new("rose_quest_tracker");
        let hovered = ctx
            .pointer_hover_pos()
            .and_then(|pos| ctx.layer_id_at(pos))
            .is_some_and(|layer| layer.id == id);
        let frame = if hovered {
            panel()
        } else {
            panel()
                .fill(egui::Color32::TRANSPARENT)
                .stroke(egui::Stroke::NONE)
        };
        let width = 230.0_f32.min(screen.width() * 0.65);
        egui::Window::new("Quest Tracker")
            .id(id)
            .frame(frame)
            .enabled(enabled)
            .open(&mut tracker_enabled)
            .collapsible(false)
            .vscroll(true)
            .default_size([width, 130.0])
            .min_width(120.0)
            .default_pos(egui::pos2(
                screen.right() - width - 18.0,
                screen.top() + 260.0,
            ))
            .show(ctx, |ui| {
                for slot in tracked {
                    if let Some(quest) = slot.get(quests) {
                        if ui
                            .add(
                                egui::Label::new(
                                    egui::RichText::new(quest_name(
                                        &game_data.quests,
                                        slot.quest_id,
                                    ))
                                    .strong(),
                                )
                                .wrap(true)
                                .sense(egui::Sense::click()),
                            )
                            .clicked()
                        {
                            state.selected = Some(slot);
                            open_from_tracker = true;
                        }
                        ui.indent(slot.index, |ui| {
                            show_objectives(ui, &mut state.objectives, quest, inventory, &game_data)
                        });
                        ui.add_space(4.0);
                    }
                }
            });
    }
    if open_from_tracker {
        ui_state_windows.quest_list_open = true;
    }

    let connected = connection.is_some_and(|conn| !conn.client_message_tx.is_closed());
    #[cfg(feature = "rmlui")]
    if let Some(port) = rmlui.as_deref_mut().filter(|port| port.quest_list.ready) {
        let enabled = enabled && !port.native_pointer_blocked();
        port.quest_list.raise_requested |= open_from_tracker;
        if let Some(slot) = rml::show(
            ctx,
            &mut port.quest_list,
            state,
            &mut ui_state_windows.quest_list_open,
            &mut tracker_enabled,
            enabled,
            connected,
            player,
            quests,
            inventory,
            &game_data,
            &ui_resources,
            &world_time,
            query_player_tooltip.get_single().ok().as_ref(),
        ) {
            let name = quest_name(&game_data.quests, slot.quest_id);
            messages.send(abandon_message(player, slot, name.as_ref()));
        }
        save_tracker_visibility(&mut config, tracker_enabled);
        return;
    }
    #[cfg(feature = "rmlui")]
    rml::hide(rmlui.as_deref_mut(), state);

    if !ui_state_windows.quest_list_open {
        save_tracker_visibility(&mut config, tracker_enabled);
        return;
    }

    let player_tooltip = query_player_tooltip.get_single().ok();
    let window = egui::Window::new("Quests")
        .frame(panel())
        .open(&mut ui_state_windows.quest_list_open)
        .enabled(enabled)
        .collapsible(false)
        .default_width(360.0)
        .default_pos([100.0, 100.0])
        .show(ctx, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(format!(
                    "Quests {} / {}",
                    active_slots(quests).count(),
                    quests.active_quests.len()
                ));
                ui.checkbox(&mut tracker_enabled, "Show quest tracker")
                    .on_hover_text("Without a selection, follows the first four active quests.");
            });
            ui.separator();
            if state.selected.is_none() {
                ui.label("No active quests.");
                return;
            }

            egui::ScrollArea::vertical()
                .id_source("quest_rows")
                .max_height(124.0)
                .show(ui, |ui| {
                    for slot in active_slots(quests) {
                        ui.push_id(slot.index, |ui| {
                            ui.horizontal(|ui| {
                                let mut tracked = state.tracked.contains(&slot.quest_id);
                                if ui
                                    .add_enabled(
                                        state.can_toggle_tracking(slot.quest_id),
                                        egui::Checkbox::without_text(&mut tracked),
                                    )
                                    .on_hover_text("Follow this quest")
                                    .on_disabled_hover_text("You can follow up to four quests.")
                                    .changed()
                                {
                                    state.set_tracked(slot.quest_id, tracked);
                                }
                                if ui
                                    .selectable_label(
                                        state.selected == Some(slot),
                                        quest_name(&game_data.quests, slot.quest_id),
                                    )
                                    .clicked()
                                {
                                    state.selected = Some(slot);
                                }
                            })
                        });
                    }
                });

            let Some((slot, quest)) = state
                .selected
                .and_then(|slot| Some((slot, slot.get(quests)?)))
            else {
                return;
            };
            let name = quest_name(&game_data.quests, slot.quest_id);
            ui.separator();
            ui.heading(name.as_ref());
            egui::ScrollArea::vertical()
                .id_source(("quest_details", slot.index, slot.quest_id))
                .max_height((screen.height() * 0.32).clamp(80.0, 220.0))
                .show(ui, |ui| {
                    for text in quest_descriptions(&game_data.quests, slot.quest_id) {
                        ui.label(text);
                    }
                    show_objectives(ui, &mut state.objectives, quest, inventory, &game_data);
                });
            ui.horizontal_wrapped(|ui| {
                let mut items = quest.items.iter().flatten();
                for _ in &quest.items {
                    show_quest_item_slot(
                        ui,
                        player_tooltip.as_ref(),
                        items.next(),
                        &game_data,
                        &ui_resources,
                    );
                }
            });
            ui.horizontal(|ui| {
                if ui.add_enabled(connected, button("Abandon")).clicked() {
                    messages.send(abandon_message(player, slot, name.as_ref()));
                }
                if let Some(timer) =
                    quest_timer(quest, &world_time, game_data.client_strings.timeout)
                {
                    ui.label(timer);
                }
            });
        });
    save_tracker_visibility(&mut config, tracker_enabled);
    if open_from_tracker {
        if let Some(window) = window {
            ctx.move_to_top(window.response.layer_id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::{ecs::system::CommandQueue, prelude::Commands};
    use rose_data::StackableItem;
    use rose_data_json::{
        full_catalog_to_quest_data, full_catalog_to_quest_triggers, FullQuestDataCatalog,
    };

    #[test]
    fn tracker_defaults_to_four_active_slots_and_prunes_finished_quests() {
        let player = Entity::from_raw(1);
        let mut quests = QuestState::default();
        for (index, id) in [(0, 10), (2, 20), (4, 30), (6, 40), (8, 50)] {
            quests.active_quests[index] = Some(ActiveQuest::new(id, None));
        }
        let mut state = UiQuestListState::default();
        state.sync_quests(player, &quests);
        let tracked_indices = |state: &UiQuestListState, quests: &QuestState| {
            state
                .tracked_slots(quests)
                .map(|slot| slot.index)
                .collect::<Vec<_>>()
        };
        assert_eq!(tracked_indices(&state, &quests), [0, 2, 4, 6]);
        state.tracked.push(50);
        let selected = state.tracked_slots(&quests).next();
        state.selected = selected;
        assert_eq!(tracked_indices(&state, &quests), [8]);

        quests.active_quests[8] = Some(ActiveQuest::new(60, None));
        state.sync_quests(player, &quests);
        assert!(state.tracked.is_empty());
        assert_eq!(
            state.selected,
            Some(QuestSlot {
                index: 0,
                quest_id: 10
            })
        );
        assert_eq!(tracked_indices(&state, &quests), [0, 2, 4, 6]);
    }

    #[test]
    fn hud_quest_clicks_match_only_the_document_row_ids_and_close() {
        let document = include_str!("../rmlui/documents/hud.rml");
        for (row, ids) in HUD_QUEST_ROWS.into_iter().enumerate() {
            for id in ids {
                assert!(document.contains(&format!(r#"id="{id}""#)));
                assert_eq!(hud_quest_row(id), Some(row));
                assert!(is_hud_quest_click(id));
            }
        }
        assert!(is_hud_quest_click(HUD_QUEST_CLOSE));
        for id in [
            HUD_QUEST_TRACKER,
            "hud-quest-list",
            "hud-quest-drag",
            "hud-quest-0",
            "hud-quest-01",
            "hud-quest-5-title",
            "hud-quest-1-objectives-extra",
            "hud-quest-close-extra",
        ] {
            assert!(!is_hud_quest_click(id));
        }
    }

    #[test]
    fn hud_quest_click_ignores_replaced_or_unshown_slots() {
        let player = Entity::from_raw(1);
        let mut quests = QuestState::default();
        quests.active_quests[2] = Some(ActiveQuest::new(20, None));
        quests.active_quests[7] = Some(ActiveQuest::new(70, None));
        let mut state = UiQuestListState::default();
        state.sync_quests(player, &quests);
        let observed: Vec<_> = state.tracked_slots(&quests).map(Some).collect();
        state.hud_rows[..2].copy_from_slice(&observed);

        quests.active_quests[7] = Some(ActiveQuest::new(80, None));
        state.sync_quests(player, &quests);
        let tracked: Vec<_> = state.tracked_slots(&quests).collect();
        let mut enabled = true;
        assert!(!state.apply_hud_clicks(
            &mut enabled,
            vec!["hud-quest-2-title".into()],
            &tracked,
            &quests
        ));
        assert_eq!(state.selected, Some(tracked[0]));
        assert!(!state.apply_hud_clicks(
            &mut enabled,
            vec!["hud-quest-3".into()],
            &tracked,
            &quests
        ));

        state.hud_rows[1] = Some(tracked[1]);
        assert!(state.apply_hud_clicks(
            &mut enabled,
            vec!["hud-quest-2-objectives".into()],
            &tracked,
            &quests
        ));
        assert_eq!(state.selected, Some(tracked[1]));

        state.sync_quests(Entity::from_raw(2), &quests);
        assert!(!state.apply_hud_clicks(
            &mut enabled,
            vec!["hud-quest-2".into()],
            &tracked,
            &quests
        ));
        assert_eq!(state.selected, Some(tracked[0]));
    }

    #[test]
    fn hud_quest_close_disables_tracker_without_opening_a_quest() {
        let mut quests = QuestState::default();
        quests.active_quests[0] = Some(ActiveQuest::new(10, None));
        let mut state = UiQuestListState::default();
        let tracked: Vec<_> = state.tracked_slots(&quests).collect();
        let mut enabled = true;
        assert!(!state.apply_hud_clicks(
            &mut enabled,
            vec![HUD_QUEST_CLOSE.into()],
            &tracked,
            &quests
        ));
        assert!(enabled);
        state.hud_rows[0] = Some(tracked[0]);
        assert!(!state.apply_hud_clicks(
            &mut enabled,
            vec![HUD_QUEST_CLOSE.into(), "hud-quest-1".into()],
            &tracked,
            &quests
        ));
        assert!(!enabled);
        assert!(!state.apply_hud_clicks(
            &mut enabled,
            vec!["hud-quest-1".into()],
            &tracked,
            &quests
        ));
        assert_eq!(state.selected, None);
        enabled = true;
        assert!(state.apply_hud_clicks(
            &mut enabled,
            vec!["hud-quest-1".into()],
            &tracked,
            &quests
        ));
    }

    #[test]
    fn hud_objectives_markup_escapes_rml_and_marks_completed_lines() {
        assert_eq!(
            hud_objectives_markup([
                (r#"Trader's <Herb> & "Spice" {{label}} 1/2"#.into(), false),
                ("Potion 2/2".into(), true),
            ]),
            concat!(
                r#"<div class="hud-quest-objective">Trader&#39;s &lt;Herb&gt; &amp; &quot;Spice&quot; "#,
                "&#123;&#123;label&#125;&#125; 1/2</div>",
                r#"<div class="hud-quest-objective done">Potion 2/2</div>"#
            )
        );
        assert!(hud_objectives_markup([]).is_empty());
    }

    #[test]
    fn abandon_sends_only_the_confirmed_slot_and_waits_for_server() {
        let mut world = World::new();
        let (client_message_tx, mut sent) = tokio::sync::mpsc::unbounded_channel();
        let (_, server_message_rx) = crossbeam_channel::unbounded();
        world.insert_resource(GameConnection {
            client_message_tx,
            server_message_rx,
        });
        let mut quests = QuestState::default();
        quests.active_quests[7] = Some(ActiveQuest::new(105, None));
        let player = world.spawn(quests).id();
        let run = |world: &mut World, quest_id, confirmed| {
            let MessageBoxEvent::Show { ok, cancel, .. } =
                abandon_message(player, QuestSlot { index: 7, quest_id }, "Quest");
            let mut queue = CommandQueue::default();
            let callback = if confirmed { ok } else { cancel }.unwrap();
            callback(&mut Commands::new(&mut queue, world));
            queue.apply(world);
        };
        run(&mut world, 105, false);
        run(&mut world, 104, true);
        assert!(sent.try_recv().is_err());
        run(&mut world, 105, true);
        assert!(matches!(
            sent.try_recv(),
            Ok(ClientMessage::QuestDelete {
                slot: 7,
                quest_id: 105
            })
        ));
        assert_eq!(
            world
                .get::<QuestState>(player)
                .unwrap()
                .get_quest(7)
                .unwrap()
                .quest_id,
            105
        );
    }

    #[test]
    fn catalog_collection_and_kill_counters_match_the_actual_checks() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../rose-offline/rose-data-json/content/quest_scripts.json");
        let scripts =
            serde_json::from_reader(std::io::BufReader::new(std::fs::File::open(path).unwrap()))
                .unwrap();
        let database = full_catalog_to_quest_data(
            FullQuestDataCatalog {
                schema: None,
                format_version: 1,
                quests: Vec::new(),
                strings: Vec::new(),
            },
            full_catalog_to_quest_triggers(scripts),
        );
        let decoder = rose_data_irose::get_data_decoder();
        for (quest_id, item, threshold, goal) in [
            (105, 129, 10, 10),
            (127, 24, 20, 20),
            (5051, 500, 2, 3),
            (5052, 499, 3, 4),
        ] {
            let objectives = scan_objectives(&database, decoder.as_ref(), quest_id);
            let [objective] = objectives.as_slice() else {
                panic!("Bad objectives for {quest_id}: {objectives:?}")
            };
            assert_eq!(objective.item, ItemReference::quest(item));
            let mut quest = ActiveQuest::new(quest_id, None);
            assert_eq!(objective.progress(&quest, None), Some((0, goal, false)));
            quest
                .try_add_item(Item::new(
                    StackableItem::new(objective.item, threshold).unwrap(),
                ))
                .unwrap();
            assert_eq!(
                objective.progress(&quest, None),
                Some((threshold, goal, threshold == goal))
            );
        }
        assert!(scan_objectives(&database, decoder.as_ref(), usize::MAX).is_empty());
    }

    #[test]
    fn non_quest_material_is_counted_from_inventory_only() {
        let item = ItemReference::material(453);
        let objective = ItemObjective {
            item,
            required: 2,
            exact: true,
            finishes_on_next_kill: false,
        };
        let mut quest = ActiveQuest::new(1, None);
        let stack = Item::new(StackableItem::new(item, 3).unwrap());
        quest.try_add_item(stack.clone()).unwrap();
        assert_eq!(objective.progress(&quest, None), None);
        let mut inventory = Inventory::new();
        assert_eq!(
            objective.progress(&quest, Some(&inventory)),
            Some((0, 2, false))
        );
        inventory.try_add_item(stack).unwrap();
        assert_eq!(
            objective.progress(&quest, Some(&inventory)),
            Some((3, 2, false))
        );
    }

    #[test]
    fn expiry_counts_subtick_time_without_underflow() {
        let mut clock = WorldTime::new(WorldTicks(100));
        clock.time_since_last_tick = Duration::from_secs(3);
        assert_eq!(
            remaining_time(WorldTicks(101), &clock),
            Duration::from_secs(7)
        );
        assert!(remaining_time(WorldTicks(99), &clock).is_zero());
        clock.time_since_last_tick = Duration::from_secs(11);
        assert!(remaining_time(WorldTicks(101), &clock).is_zero());
    }
}
