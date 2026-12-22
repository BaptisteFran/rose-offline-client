use std::fmt::Write;

use bevy::prelude::{Entity, Local, Query, Res, ResMut, State, With};
use bevy_egui::{egui, EguiContexts};
use rose_game_common::messages::achievement::AchievementProgress;

use crate::{
    components::PlayerCharacter,
    resources::{AppState, GameConnection},
    rosebrowser_features::achievement_titles::{
        EquippedTitleIds, Title, TitleCatalog, TitleCategory, TitleGoal, TitleSession,
    },
    ui::{rose_style, UiStateWindows},
};

use super::ui_drag_and_drop_system::ui_modal_open;

#[cfg(feature = "rmlui")]
use {crate::rmlui::RmlUiPort, bevy::ecs::change_detection::DetectChanges};

#[cfg(feature = "rmlui")]
mod rml;

const CATEGORIES: [(TitleCategory, &str); 2] = [
    (TitleCategory::Challenge, "Challenge"),
    (TitleCategory::Event, "Event"),
];
const NO_TITLES: &str = "No titles in this category.";

#[derive(Default)]
pub(crate) struct TitlesUiState {
    entity: Option<Entity>,
    selection: Selection,
    #[cfg(feature = "rmlui")]
    rml: rml::TitlesPanel,
}

#[derive(Default)]
struct Selection {
    category: TitleCategory,
    selected: Option<u16>,
}

impl Selection {
    fn set_category(&mut self, category: TitleCategory) -> bool {
        if self.category == category {
            return false;
        }
        self.category = category;
        self.selected = None;
        true
    }

    fn resolve(&mut self, rows: &[(u16, usize)]) -> Option<u16> {
        self.selected = self
            .selected
            .filter(|&id| rows.iter().any(|&(row, _)| row == id))
            .or_else(|| rows.first().map(|&(id, _)| id));
        self.selected
    }
}

fn indentation(depth: usize) -> usize {
    depth.min(8) * 16
}

#[derive(Clone, Copy)]
struct TitlesView<'a> {
    catalog: Option<&'a TitleCatalog>,
    session: Option<&'a TitleSession>,
    connected: bool,
}

impl<'a> TitlesView<'a> {
    fn rows(&self, category: TitleCategory) -> &'a [(u16, usize)] {
        self.catalog.map_or(&[], |catalog| catalog.rows(category))
    }

    fn title(&self, id: u16) -> Option<&'a Title> {
        self.catalog?.get(id)
    }

    fn equipped(&self) -> Option<EquippedTitleIds> {
        self.session?.equipped_pair()
    }

    fn equipped_text(&self) -> Option<String> {
        let pair = self.equipped()?;
        let titles = self
            .catalog
            .map_or([None; 2], |catalog| catalog.equipped(pair));
        Some(pair_text(
            pair,
            titles.map(|title| title.map(|title| title.name.as_str())),
        ))
    }

    fn row_status(&self, id: u16, title: &Title, pair: Option<EquippedTitleIds>) -> &'static str {
        if pair.is_some_and(|pair| id == pair.primary || id == pair.child) {
            "Equipped"
        } else if self.unlocked(id) {
            "Unlocked"
        } else if title.goal.is_none() {
            "Unavailable"
        } else if self.has_status() {
            "Locked"
        } else {
            ""
        }
    }

    fn has_status(&self) -> bool {
        self.session.is_some_and(TitleSession::has_status)
    }

    fn unlocked(&self, id: u16) -> bool {
        self.session
            .and_then(|session| session.progress(id))
            .is_some_and(|progress| progress.unlocked)
    }

    fn progress_text(&self, id: u16, title: &Title) -> String {
        let progress = self.session.and_then(|session| session.progress(id));
        let mut text = goal_text(title.goal, progress, self.has_status());
        if progress.is_some_and(|progress| progress.unlocked) && !self.unlocked(title.parent_id) {
            if let Some(parent) = self.title(title.parent_id) {
                let _ = write!(text, " Requires unlocking {} to equip.", parent.name);
            }
        }
        text
    }

    fn message(&self) -> &'static str {
        match (self.catalog, self.session) {
            (None, _) => "Title catalog unavailable.",
            _ if !self.connected => "Not connected to the game server.",
            (Some(catalog), Some(session)) => session.message(catalog).unwrap_or(""),
            (_, None) => "Waiting for title data from the server…",
        }
    }

    fn controls(&self, selected: Option<u16>) -> Controls {
        let Some(session) = self.session.filter(|_| self.connected) else {
            return Controls::default();
        };
        Controls {
            equip: selected.filter(|&id| {
                self.catalog
                    .is_some_and(|catalog| session.can_equip(catalog, id))
            }),
            remove: session.can_remove(),
        }
    }
}

fn pair_text(pair: EquippedTitleIds, names: [Option<&str>; 2]) -> String {
    let [primary, child] = names.map(|name| name.unwrap_or("Unknown title"));
    match (pair.primary, pair.child) {
        (0, 0) => "Equipped: None".into(),
        (0, _) => format!("Equipped: {child}"),
        (_, 0) => format!("Equipped: {primary}"),
        _ => format!("Equipped: {primary} / {child}"),
    }
}

fn goal_text(
    goal: Option<TitleGoal>,
    progress: Option<AchievementProgress>,
    has_status: bool,
) -> String {
    let (label, target) = match goal {
        Some(TitleGoal::Level { target }) => ("Level", target),
        Some(TitleGoal::Friends { target }) => ("Friends", target),
        Some(TitleGoal::Kills { target }) => ("Target kills", target),
        Some(TitleGoal::Manual) => {
            return if progress.is_some_and(|progress| progress.unlocked) {
                "Title unlocked.".into()
            } else {
                "Use the matching title manual from your inventory to unlock this title.".into()
            };
        }
        None => return "Condition unavailable on this server.".into(),
    };
    if has_status {
        let count = progress.map_or(0, |progress| progress.progress);
        format!("{label}: {count} / {target}")
    } else {
        format!("{label}: — / {target}")
    }
}

fn bonuses_text(bonuses: &[(u16, i32)]) -> String {
    let mut text = "Bonuses: ".to_owned();
    if bonuses.is_empty() {
        text.push_str("None");
    }
    for (index, &(ability, value)) in bonuses.iter().enumerate() {
        if index != 0 {
            text.push_str(", ");
        }
        // Match the web title labels, including raw IDs for unknown donor abilities.
        let label = match ability {
            10 => "Strength",
            11 => "Dexterity",
            12 => "Intelligence",
            13 => "Concentration",
            14 => "Charm",
            15 => "Sense",
            16 => "HP",
            17 => "MP",
            18 => "Attack Power",
            19 => "Defence",
            20 => "Hit Rate",
            21 => "Magic Resistance",
            22 => "Dodge Rate",
            23 => "Movement Speed",
            24 => "Attack Speed",
            25 => "Weight Limit",
            26 => "Critical Rate",
            27 => "HP Recovery",
            28 => "MP Recovery",
            29 => "MP Consumption Rate",
            38 => "Max HP",
            39 => "Max MP",
            72 => "Drop Rate",
            _ => "",
        };
        if label.is_empty() {
            let _ = write!(text, "Ability #{ability}");
        } else {
            text.push_str(label);
        }
        let sign = if value > 0 { "+" } else { "" };
        let _ = write!(text, " {sign}{value}");
    }
    text
}

#[derive(Default)]
struct Controls {
    equip: Option<u16>,
    remove: bool,
}

enum Request {
    Equip(u16),
    Remove,
}

impl Request {
    fn send(
        self,
        catalog: Option<&TitleCatalog>,
        session: &mut TitleSession,
        connection: &GameConnection,
    ) {
        match self {
            Self::Equip(id) => {
                if let Some(catalog) = catalog.filter(|catalog| session.can_equip(catalog, id)) {
                    session.equip(catalog, id, connection);
                }
            }
            Self::Remove if session.can_remove() => session.remove(connection),
            Self::Remove => {}
        }
    }
}

fn draw_egui(
    ctx: &egui::Context,
    open: &mut bool,
    state: &mut TitlesUiState,
    view: TitlesView<'_>,
    enabled: bool,
) -> Option<Request> {
    let screen = ctx.screen_rect();
    let height = (screen.height() - 150.0).max(60.0);
    egui::Window::new("Titles")
        .frame(rose_style::panel())
        .pivot(egui::Align2::CENTER_CENTER)
        .default_pos(screen.center())
        .default_width((screen.width() - 30.0).clamp(180.0, 420.0))
        .collapsible(false)
        .resizable(false)
        .enabled(enabled)
        .open(open)
        .show(ctx, |ui| {
            let mut reset_scroll = false;
            let selection = &mut state.selection;
            ui.horizontal(|ui| {
                for (category, label) in CATEGORIES {
                    if ui
                        .selectable_label(selection.category == category, label)
                        .clicked()
                    {
                        reset_scroll |= selection.set_category(category);
                    }
                }
            });

            let rows = view.rows(selection.category);
            let selected = selection.resolve(rows);
            let parent = selected
                .and_then(|id| view.title(id))
                .map(|title| title.parent_id);
            let pair = view.equipped();
            let mut list = egui::ScrollArea::vertical()
                .id_source(("title-rows", state.entity))
                .max_height((height * 0.6).min(220.0));
            if reset_scroll {
                list = list.vertical_scroll_offset(0.0);
            }
            if rows.is_empty() && view.catalog.is_some() {
                ui.weak(NO_TITLES);
            }
            let row_height = ui.spacing().interact_size.y.max(22.0);
            list.show_rows(ui, row_height, rows.len(), |ui, range| {
                for &(id, depth) in &rows[range] {
                    let Some(title) = view.title(id) else {
                        continue;
                    };
                    let [r, g, b] = title.color;
                    let color = egui::Color32::from_rgb(r, g, b);
                    let mut label = egui::text::LayoutJob::default();
                    label.wrap.max_rows = 1;
                    label.append(
                        &title.name,
                        indentation(depth) as f32,
                        egui::TextFormat {
                            color,
                            underline: if parent == Some(id) {
                                egui::Stroke::new(1.0_f32, color)
                            } else {
                                egui::Stroke::NONE
                            },
                            ..Default::default()
                        },
                    );
                    let status = view.row_status(id, title, pair);
                    if !status.is_empty() {
                        label.append(
                            status,
                            12.0,
                            egui::TextFormat {
                                color: ui.visuals().weak_text_color(),
                                ..Default::default()
                            },
                        );
                    }
                    if ui
                        .add_sized(
                            [ui.available_width(), row_height],
                            egui::SelectableLabel::new(selected == Some(id), label),
                        )
                        .on_hover_text(&title.name)
                        .clicked()
                    {
                        selection.selected = Some(id);
                    }
                }
            });

            let selected = selection.selected;
            if let Some((id, title)) = selected.zip(selected.and_then(|id| view.title(id))) {
                ui.separator();
                egui::ScrollArea::vertical()
                    .id_source(("title-details", id))
                    .max_height((height * 0.4).min(130.0))
                    .show(ui, |ui| {
                        let [r, g, b] = title.color;
                        ui.label(
                            egui::RichText::new(&title.name)
                                .strong()
                                .color(egui::Color32::from_rgb(r, g, b)),
                        );
                        if !title.description.is_empty() {
                            ui.label(&title.description);
                        }
                        ui.label(view.progress_text(id, title));
                        ui.label(bonuses_text(&title.bonuses));
                    });
            }
            if let Some(equipped) = view.equipped_text() {
                ui.label(equipped);
            }
            let message = view.message();
            if !message.is_empty() {
                ui.weak(message);
            }
            let controls = view.controls(selected);
            ui.horizontal(|ui| {
                let equip = ui
                    .add_enabled(controls.equip.is_some(), rose_style::button("Equip"))
                    .clicked();
                let remove = ui
                    .add_enabled(controls.remove, rose_style::button("Remove"))
                    .clicked();
                if equip {
                    controls.equip.map(Request::Equip)
                } else {
                    remove.then_some(Request::Remove)
                }
            })
            .inner
        })
        .and_then(|response| response.inner.flatten())
}

pub(crate) fn ui_achievement_titles_system(
    mut egui: EguiContexts,
    mut state: Local<TitlesUiState>,
    mut windows: ResMut<UiStateWindows>,
    player: Query<Entity, With<PlayerCharacter>>,
    scene: Option<Res<State<AppState>>>,
    catalog: Option<Res<TitleCatalog>>,
    mut session: Option<ResMut<TitleSession>>,
    connection: Option<Res<GameConnection>>,
    #[cfg(feature = "rmlui")] mut port: Option<ResMut<RmlUiPort>>,
) {
    let in_game = scene.is_none_or(|scene| matches!(scene.get(), AppState::Game));
    let entity = if in_game {
        player.get_single().ok()
    } else {
        None
    };
    if state.entity != entity {
        if state.entity.is_some() {
            windows.achievement_titles_open = false;
        }
        *state = TitlesUiState {
            entity,
            ..Default::default()
        };
    }
    if entity.is_none() && windows.achievement_titles_open {
        windows.achievement_titles_open = false;
    }
    if !windows.achievement_titles_open || windows.menu_open {
        #[cfg(feature = "rmlui")]
        if let Some(port) = port.as_deref_mut() {
            port.achievement_titles.visible = false;
            port.achievement_titles.take_clicks();
        }
        return;
    }

    let ctx = egui.ctx_mut();
    let enabled = !ui_modal_open(ctx, &windows);
    let connection = connection
        .as_deref()
        .filter(|connection| !connection.client_message_tx.is_closed());
    let view = TitlesView {
        catalog: catalog.as_deref(),
        session: session.as_deref(),
        connected: connection.is_some(),
    };

    #[cfg(feature = "rmlui")]
    let rml_panel = port
        .as_deref_mut()
        .filter(|port| port.achievement_titles.ready);
    #[cfg(feature = "rmlui")]
    let request = if let Some(port) = rml_panel {
        let enabled = enabled && !port.native_pointer_blocked();
        let state = &mut *state;
        state.rml.draw(
            &mut port.achievement_titles,
            &mut windows.achievement_titles_open,
            &mut state.selection,
            view,
            enabled,
            catalog.as_ref().is_some_and(|catalog| catalog.is_changed()),
        )
    } else {
        draw_egui(
            ctx,
            &mut windows.achievement_titles_open,
            &mut state,
            view,
            enabled,
        )
    };
    #[cfg(not(feature = "rmlui"))]
    let request = draw_egui(
        ctx,
        &mut windows.achievement_titles_open,
        &mut state,
        view,
        enabled,
    );

    if let (Some(request), Some(connection)) = (request, connection) {
        if let Some(session) = session.as_deref_mut() {
            // No local equip or unlock prediction; the next draw reads the server's pair.
            request.send(catalog.as_deref(), session, connection);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selection_uses_catalog_order_and_resets_on_category_change() {
        let mut selection = Selection::default();
        let challenge = [(52, 0), (12, 1), (10, 0)];
        assert_eq!(selection.resolve(&challenge), Some(52));
        selection.selected = Some(12);
        assert!(!selection.set_category(TitleCategory::Challenge));
        assert_eq!(selection.resolve(&challenge), Some(12));
        assert!(selection.set_category(TitleCategory::Event));
        assert_eq!(selection.resolve(&[(80, 0), (81, 1)]), Some(80));
        assert_eq!(selection.resolve(&[]), None);
        assert_eq!(indentation(1) - indentation(0), 16);
    }

    #[test]
    fn details_distinguish_unknown_progress_manuals_and_unavailable_conditions() {
        let progress = AchievementProgress {
            id: 2,
            unlocked: true,
            progress: 10,
        };
        let goal = Some(TitleGoal::Kills { target: 10 });
        assert_eq!(
            goal_text(goal, Some(progress), false),
            "Target kills: — / 10"
        );
        assert_eq!(
            goal_text(goal, Some(progress), true),
            "Target kills: 10 / 10"
        );
        assert_eq!(
            goal_text(Some(TitleGoal::Friends { target: 3 }), None, true),
            "Friends: 0 / 3"
        );
        assert!(goal_text(Some(TitleGoal::Manual), Some(progress), false)
            .starts_with("Title unlocked."));
        assert!(goal_text(Some(TitleGoal::Manual), None, true)
            .starts_with("Use the matching title manual"));
        assert_eq!(
            goal_text(None, None, true),
            "Condition unavailable on this server."
        );
    }

    #[test]
    fn egui_fallback_can_open_without_title_resources() {
        let ctx = egui::Context::default();
        let mut open = true;
        let mut state = TitlesUiState::default();
        let view = TitlesView {
            catalog: None,
            session: None,
            connected: false,
        };
        let mut draw = |ctx: &egui::Context| {
            assert!(draw_egui(ctx, &mut open, &mut state, view, true).is_none());
        };
        let _ = ctx.run(egui::RawInput::default(), &mut draw);
        let output = ctx.run(egui::RawInput::default(), draw);
        assert!(open);
        assert!(output
            .shapes
            .iter()
            .any(|egui::epaint::ClippedShape(_, shape)| {
                matches!(shape, egui::Shape::Text(text) if text.galley.text() == view.message())
            }));
        assert_eq!(view.message(), "Title catalog unavailable.");
        assert!(view.controls(Some(1)).equip.is_none());
        assert!(!view.controls(Some(1)).remove);
    }

    #[test]
    fn bonuses_and_pair_preserve_signed_values_and_unknown_entries() {
        assert_eq!(
            bonuses_text(&[(18, 5), (27, -2), (175, 0)]),
            "Bonuses: Attack Power +5, HP Recovery -2, Ability #175 0"
        );
        assert_eq!(
            pair_text(EquippedTitleIds::default(), [None, None]),
            "Equipped: None"
        );
        let pair = EquippedTitleIds {
            primary: 1,
            child: 2,
        };
        assert_eq!(
            pair_text(pair, [Some("Leader"), Some("Scout")]),
            "Equipped: Leader / Scout"
        );
        assert_eq!(
            pair_text(pair, [Some("Leader"), None]),
            "Equipped: Leader / Unknown title"
        );
    }
}
