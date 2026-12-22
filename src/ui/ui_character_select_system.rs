use std::{
    fmt::Write,
    time::{Duration, Instant},
};

use bevy::prelude::{
    AssetServer, Assets, Camera3d, Commands, DetectChanges, Entity, EventWriter, Local, Query, Res,
    ResMut, With,
};
use bevy_egui::{egui, EguiContexts};
use rose_game_common::{
    components::CharacterGender,
    messages::{
        client::ClientMessage,
        server::{CharacterListItem, RenameCharacterError},
    },
};

use crate::{
    animation::CameraAnimation,
    events::{CharacterSelectEvent, MessageBoxEvent},
    resources::{
        CharacterList, CharacterSelectState, GameConnection, GameData, UiResources, WorldConnection,
    },
    rmlui::{edit_in_box, push_escaped_text, Panel, RmlUiPort},
    ui::widgets::Dialog,
};

use super::{
    ui_login_system::{entry_button, entry_enter_pressed, entry_window},
    ui_message_box_system::modal_message_box_open,
};

const SELECT_PANEL: &str = "characters-select";
const CREATE_PANEL: &str = "characters-create";
const RENAME_PANEL: &str = "characters-rename";
const CREATE_NAME: &str = "characters-create-name";
const RENAME_NAME: &str = "characters-rename-name";
const ROW_PREFIX: &str = "characters-row-";

// Match the RoseBrowser creator: 24 faces at stride 7; omitted hairstyles
// are empty or duplicate models in LIST_MHAIR/LIST_WHAIR.ZSC.
const FACE_COUNT: usize = 24;
const MALE_HAIR_STYLES: &[i32] = &[
    0, 5, 10, 15, 20, 25, 30, 35, 45, 50, 55, 60, 65, 70, 75, 90, 95, 100, 105, 110, 115, 120, 125,
    130, 135, 140, 145, 150, 155, 160, 165, 170, 175, 180, 185,
];
const FEMALE_HAIR_STYLES: &[i32] = &[
    0, 5, 10, 15, 20, 25, 30, 35, 45, 50, 55, 60, 65, 70, 75, 80, 85, 90, 95, 100, 105, 110, 115,
    125, 130, 135, 140, 145, 150, 155, 160, 165, 170, 175, 180, 185,
];

#[derive(Default)]
pub struct NativeCharacterCreate {
    name: String,
    female: bool,
    face: usize,
    hair: usize,
    initial_focus_set: bool,
}

impl NativeCharacterCreate {
    fn show(&mut self, ctx: &egui::Context) -> Option<CreateAction> {
        entry_window(ctx, "Create Character")
            .anchor(egui::Align2::RIGHT_CENTER, [-24.0, 0.0])
            .show(ctx, |ui| {
                let name_field = ui.add(
                    egui::TextEdit::singleline(&mut self.name)
                        .hint_text("Character name")
                        .desired_width(f32::INFINITY),
                );
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut self.female, false, "Male");
                    ui.selectable_value(&mut self.female, true, "Female");
                });
                let hair_count = self.hair_styles().len();
                self.hair = self.hair.min(hair_count - 1);
                preset_choices(ui, "Face", &mut self.face, FACE_COUNT);
                preset_choices(ui, "Hair", &mut self.hair, hair_count);
                ui.separator();
                if !ui.is_enabled() {
                    self.initial_focus_set = false;
                    return None;
                }
                if !self.initial_focus_set {
                    name_field.request_focus();
                    self.initial_focus_set = true;
                }

                let create = ui.add(entry_button("Create")).clicked();
                if ui.button("Back").clicked() {
                    Some(CreateAction::Back)
                } else if create || (name_field.lost_focus() && entry_enter_pressed(ctx)) {
                    let action = self.submit();
                    if matches!(action, CreateAction::InvalidName) {
                        name_field.request_focus();
                    }
                    Some(action)
                } else {
                    None
                }
            })
            .and_then(|response| response.inner.flatten())
    }

    fn hair_styles(&self) -> &'static [i32] {
        if self.female {
            FEMALE_HAIR_STYLES
        } else {
            MALE_HAIR_STYLES
        }
    }

    fn submit(&self) -> CreateAction {
        let name = self.name.trim();
        if !(4..=20).contains(&name.len()) || !name.bytes().all(|byte| byte.is_ascii_alphanumeric())
        {
            return CreateAction::InvalidName;
        }
        CreateAction::Submit(ClientMessage::CreateCharacter {
            gender: if self.female {
                CharacterGender::Female
            } else {
                CharacterGender::Male
            },
            face: 1 + 7 * self.face as i32,
            hair: self.hair_styles()[self.hair],
            name: name.to_owned(),
            birth_stone: 0,
            start_point: 0,
            weapon_type: 0,
        })
    }

    fn change_preset(&mut self, hit: &str) {
        let hair_count = self.hair_styles().len();
        match hit {
            "characters-create-gender-prev" | "characters-create-gender-next" => {
                self.female = !self.female;
                self.hair = self.hair.min(self.hair_styles().len() - 1);
            }
            "characters-create-face-prev" => self.face = (self.face + FACE_COUNT - 1) % FACE_COUNT,
            "characters-create-face-next" => self.face = (self.face + 1) % FACE_COUNT,
            "characters-create-hair-prev" => self.hair = (self.hair + hair_count - 1) % hair_count,
            "characters-create-hair-next" => self.hair = (self.hair + 1) % hair_count,
            _ => {}
        }
    }

    fn show_rml(
        &mut self,
        ctx: &egui::Context,
        panel: &mut Panel,
        hits: &[String],
        enabled: bool,
    ) -> Option<CreateAction> {
        if enabled && clicked(hits, "characters-create-back") {
            return Some(CreateAction::Back);
        }
        for hit in hits {
            self.change_preset(hit);
        }
        panel.set_text(
            "characters-create-gender",
            if self.female { "Female" } else { "Male" },
        );
        panel.set_text("characters-create-face", (self.face + 1).to_string());
        panel.set_text("characters-create-hair", (self.hair + 1).to_string());
        let field = draw_rml_name(
            ctx,
            panel,
            CREATE_NAME,
            "characters-create-fields",
            enabled,
            &mut self.initial_focus_set,
            egui::TextEdit::singleline(&mut self.name).hint_text("Name"),
        );
        if !enabled {
            return None;
        }
        if clicked(hits, "characters-create-submit") || field_enter(ctx, field.as_ref()) {
            let action = self.submit();
            if matches!(action, CreateAction::InvalidName) {
                if let Some(field) = field {
                    field.request_focus();
                }
            }
            Some(action)
        } else {
            None
        }
    }
}

fn preset_choices(ui: &mut egui::Ui, label: &str, index: &mut usize, count: usize) {
    egui::ComboBox::from_label(label)
        .selected_text((1 + *index).to_string())
        .show_ui(ui, |ui| {
            for choice in 0..count {
                ui.selectable_value(index, choice, (1 + choice).to_string());
            }
        });
}

enum CreateAction {
    Back,
    InvalidName,
    Submit(ClientMessage),
}

#[derive(Default)]
pub struct NativeCharacterRename {
    name: String,
    initial_focus_set: bool,
}

impl NativeCharacterRename {
    fn show(
        &mut self,
        ctx: &egui::Context,
        current_name: &str,
        error: Option<RenameCharacterError>,
    ) -> Option<RenameAction> {
        entry_window(ctx, "Rename Character")
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                if let Some(error) = error {
                    ui.label(rename_error_text(error));
                }
                ui.label(rename_prompt(current_name));
                let name_field = ui.add(rename_editor(&mut self.name).desired_width(f32::INFINITY));
                if !ui.is_enabled() {
                    self.initial_focus_set = false;
                    return None;
                }
                if !self.initial_focus_set {
                    name_field.request_focus();
                    self.initial_focus_set = true;
                }

                ui.horizontal(|ui| {
                    let rename = ui.add(entry_button("Rename")).clicked();
                    if ui.button("Cancel").clicked() {
                        Some(RenameAction::Cancel)
                    } else if rename || (name_field.lost_focus() && entry_enter_pressed(ctx)) {
                        Some(RenameAction::Submit)
                    } else {
                        None
                    }
                })
                .inner
            })
            .and_then(|response| response.inner.flatten())
    }

    fn show_rml(
        &mut self,
        ctx: &egui::Context,
        panel: &mut Panel,
        current_name: &str,
        error: Option<RenameCharacterError>,
        hits: &[String],
        enabled: bool,
    ) -> Option<RenameAction> {
        if enabled && clicked(hits, "characters-rename-cancel") {
            return Some(RenameAction::Cancel);
        }
        panel.set_text("characters-rename-prompt", rename_prompt(current_name));
        panel.set_text(
            "characters-rename-error",
            error.map_or("", rename_error_text),
        );
        panel.set_class(
            "characters-rename-error",
            "characters-hidden",
            error.is_none(),
        );
        let field = draw_rml_name(
            ctx,
            panel,
            RENAME_NAME,
            "characters-rename-fields",
            enabled,
            &mut self.initial_focus_set,
            rename_editor(&mut self.name),
        );
        if !enabled {
            return None;
        }
        if clicked(hits, "characters-rename-submit") || field_enter(ctx, field.as_ref()) {
            Some(RenameAction::Submit)
        } else {
            None
        }
    }
}

enum RenameAction {
    Cancel,
    Submit,
}

fn rename_prompt(current_name: &str) -> String {
    format!(
        "Your character name \"{current_name}\" is no longer available. Please choose a new name:"
    )
}

fn rename_error_text(error: RenameCharacterError) -> &'static str {
    match error {
        RenameCharacterError::Failed => "Rename failed. Please try again.",
        RenameCharacterError::AlreadyExists => "That name is already taken.",
        RenameCharacterError::InvalidValue => "Names must be 4-20 alphanumeric characters.",
    }
}

fn rename_editor(name: &mut String) -> egui::TextEdit<'_> {
    egui::TextEdit::singleline(name)
        .hint_text("New character name")
        .char_limit(20)
}

fn clicked(hits: &[String], id: &str) -> bool {
    hits.iter().any(|hit| hit == id)
}

fn field_enter(ctx: &egui::Context, field: Option<&egui::Response>) -> bool {
    field.is_some_and(egui::Response::lost_focus) && entry_enter_pressed(ctx)
}

fn draw_rml_name(
    ctx: &egui::Context,
    panel: &mut Panel,
    field: &str,
    fields: &str,
    enabled: bool,
    initial_focus_set: &mut bool,
    editor: egui::TextEdit<'_>,
) -> Option<egui::Response> {
    let id = egui::Id::new(field);
    // element_box gives unclipped bounds, including when a short window scrolls the form.
    let rect = panel
        .rect(field)
        .zip(panel.rect(fields))
        .map(|(field, fields)| field.intersect(fields).intersect(ctx.screen_rect()))
        .filter(egui::Rect::is_positive);
    if !enabled || rect.is_none() {
        ctx.memory_mut(|memory| memory.surrender_focus(id));
        *initial_focus_set = false;
    }
    let response = rect.map(|rect| {
        edit_in_box(
            ctx,
            id,
            rect,
            enabled,
            editor
                .id(id)
                .frame(false)
                .font(egui::FontId::proportional(13.0))
                .text_color(egui::Color32::from_rgb(245, 237, 218))
                .desired_width(f32::INFINITY),
        )
    });
    if enabled && !*initial_focus_set {
        if let Some(response) = response.as_ref() {
            response.request_focus();
            *initial_focus_set = true;
        }
    }
    panel.set_class(
        field,
        "characters-focused",
        enabled && response.as_ref().is_some_and(egui::Response::has_focus),
    );
    response
}

#[derive(Default)]
pub struct RmlCharacterSelect {
    view: Option<&'static str>,
    roster: DisplayedRoster,
}

impl RmlCharacterSelect {
    fn begin(
        &mut self,
        panel: &mut Panel,
        view: Option<&'static str>,
        blocked: bool,
    ) -> (bool, Vec<String>) {
        let hits = panel.take_clicks();
        let same_view = view.is_some() && self.view == view && panel.visible && panel.ready;
        let interactive = same_view && !blocked;
        if !interactive || view != Some(SELECT_PANEL) {
            self.roster.last_row_click = None;
        }
        panel.visible = panel.ready && view.is_some();
        self.view = view.filter(|_| panel.visible);
        if panel.visible {
            for id in [SELECT_PANEL, CREATE_PANEL, RENAME_PANEL] {
                panel.set_class(id, "characters-hidden", view != Some(id));
            }
        }
        (same_view, if interactive { hits } else { Vec::new() })
    }
}

#[derive(Default)]
struct DisplayedRoster {
    revision: u64,
    names: Vec<String>,
    target: Option<(usize, bool)>, // selected slot and pending-deletion flag
    buttons_stable: bool,
    last_row_click: Option<(usize, Instant)>,
}

impl DisplayedRoster {
    fn changed(&self, characters: &[CharacterListItem]) -> bool {
        self.names
            .iter()
            .map(String::as_str)
            .ne(characters.iter().map(|row| row.info.name.as_str()))
    }

    fn restore_selection(
        &self,
        characters: &[CharacterListItem],
        selected: Option<usize>,
        same_view: bool,
    ) -> Option<usize> {
        let selected = selected.filter(|&slot| slot < characters.len());
        if same_view && !self.changed(characters) {
            return selected;
        }
        let shown_slot = self.target.map(|(slot, _)| slot);
        // On refresh, honor newer scene selections when possible. The core may
        // have already reset an out-of-range slot (or reset it after creation).
        let old_slot = if same_view && shown_slot.is_some_and(|slot| slot < characters.len()) {
            selected.or(shown_slot)
        } else {
            shown_slot
        };
        old_slot
            .and_then(|slot| self.names.get(slot))
            .and_then(|name| characters.iter().position(|row| row.info.name == *name))
            .or(selected)
    }

    fn same_character(&self, characters: &[CharacterListItem], slot: usize) -> bool {
        self.names
            .get(slot)
            .zip(characters.get(slot))
            .is_some_and(|(name, row)| *name == row.info.name)
    }

    fn same_target(&self, characters: &[CharacterListItem], selected: Option<usize>) -> bool {
        self.target == selected_target(characters, selected)
            && selected.is_none_or(|slot| self.same_character(characters, slot))
    }

    fn row_hit(&self, id: &str, characters: &[CharacterListItem]) -> Option<usize> {
        let (revision, slot) = id.strip_prefix(ROW_PREFIX)?.split_once('-')?;
        let slot = slot.parse().ok()?;
        // The runtime can enqueue a hit before replacing the DOM that frame.
        // Check both the displayed ID and who still occupies that slot now.
        (revision.parse::<u64>().ok()? == self.revision && self.same_character(characters, slot))
            .then_some(slot)
    }

    fn read_hits(
        &mut self,
        characters: &[CharacterListItem],
        selected: Option<usize>,
        can_create: bool,
        hits: &[String],
        enter: bool,
        now: Instant,
    ) -> SelectInput {
        let mut input = SelectInput::default();
        let mut double_clicked = false;
        for hit in hits {
            if let Some(slot) = self.row_hit(hit, characters) {
                if input.row != Some(slot) {
                    double_clicked = false;
                }
                if self.last_row_click.take().is_some_and(|(previous, time)| {
                    previous == slot
                        && now.saturating_duration_since(time) < Duration::from_millis(250)
                }) {
                    double_clicked = true;
                } else {
                    self.last_row_click = Some((slot, now));
                }
                input.row = Some(slot);
            } else {
                self.last_row_click = None;
                match hit.as_str() {
                    "characters-select-play" => input.play = true,
                    "characters-select-create" => input.create = true,
                    "characters-select-delete" => input.delete = true,
                    "characters-select-back" => input.back = true,
                    _ => {}
                }
            }
        }
        let selected = input.row.or(selected);
        let target = selected_target(characters, selected);
        let same_target = self.same_target(characters, selected);
        // Play/Delete buttons have static IDs. A queued click must not act on
        // a different selection or flip a "Cancel deletion" into a deletion.
        let same_button_target = self.buttons_stable && same_target;
        input.create &= can_create;
        input.delete &= target.is_some() && same_button_target;
        input.play = target.is_some_and(|(_, deleting)| !deleting)
            && ((input.play && same_button_target)
                || double_clicked
                || (enter && (same_target || input.row.is_some())));
        input
    }

    fn record(&mut self, characters: &[CharacterListItem], selected: Option<usize>) {
        self.buttons_stable = self.same_target(characters, selected);
        self.target = selected_target(characters, selected);
        if self.changed(characters) {
            self.revision = self.revision.wrapping_add(1);
            self.names = characters.iter().map(|row| row.info.name.clone()).collect();
            self.last_row_click = None;
        }
    }

    fn render(
        &mut self,
        panel: &mut Panel,
        rows: Option<&[CharacterListItem]>,
        game_data: &GameData,
        selected: Option<usize>,
        can_create: bool,
    ) {
        let characters = rows.unwrap_or_default();
        self.record(characters, selected);
        panel.set_markup("characters-list", roster_markup(rows, self.revision));
        // Keep the row nodes alive through selection and timer updates: a
        // second mouse press may already be held when the first hit is read.
        for (slot, character) in characters.iter().enumerate() {
            let id = row_id(self.revision, slot);
            let mut detail = String::new();
            push_escaped_text(&mut detail, &character_detail(character, game_data));
            panel.set_text(
                format!("{id}-level"),
                format!("Level: {}", character.level.level),
            );
            panel.set_markup(format!("{id}-detail"), detail);
            panel.set_class(id, "characters-selected", selected == Some(slot));
        }
        panel.set_class(
            "characters-select-create",
            "characters-disabled",
            !can_create,
        );
        panel.set_class(
            "characters-select-delete",
            "characters-disabled",
            self.target.is_none(),
        );
        panel.set_class(
            "characters-select-play",
            "characters-disabled",
            self.target.is_none_or(|(_, deleting)| deleting),
        );
        panel.set_text(
            "characters-delete-label",
            delete_label(self.target.is_some_and(|(_, deleting)| deleting)),
        );
    }
}

fn selected_target(
    characters: &[CharacterListItem],
    selected: Option<usize>,
) -> Option<(usize, bool)> {
    let slot = selected?;
    Some((slot, characters.get(slot)?.delete_time.is_some()))
}

fn row_id(revision: u64, slot: usize) -> String {
    format!("{ROW_PREFIX}{revision}-{slot}")
}

fn roster_markup(rows: Option<&[CharacterListItem]>, revision: u64) -> String {
    let characters = match rows {
        None => return "<div class=\"characters-empty\">Loading characters…</div>".into(),
        Some([]) => {
            return "<div class=\"characters-empty\">No characters yet. Create one to play.</div>"
                .into()
        }
        Some(rows) => rows,
    };
    let mut markup = String::new();
    for (slot, character) in characters.iter().enumerate() {
        let id = row_id(revision, slot);
        let _ = write!(
            markup,
            "<div id=\"{id}\" class=\"characters-row\"><span class=\"characters-row-name\">"
        );
        push_escaped_text(&mut markup, &character.info.name);
        let _ = write!(markup, "</span><br /><span id=\"{id}-level\"></span><br /><span id=\"{id}-detail\"></span></div>");
    }
    markup
}

fn character_detail(character: &CharacterListItem, game_data: &GameData) -> String {
    if let Some(delete_time) = character.delete_time.as_ref() {
        let minutes = delete_time.get_time_until_delete().as_secs() / 60;
        format!("Deleting in {}h {}m", minutes / 60, minutes % 60)
    } else {
        let job = game_data.string_database.get_job_name(character.info.job);
        if job.is_empty() {
            format!("Job: {}", character.info.job)
        } else {
            format!("Job: {job}")
        }
    }
}

fn delete_label(deleting: bool) -> &'static str {
    if deleting {
        "Cancel deletion"
    } else {
        "Delete Character"
    }
}

#[derive(Default)]
struct SelectInput {
    row: Option<usize>,
    play: bool,
    create: bool,
    delete: bool,
    back: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SelectAction {
    Back,
    Create,
    Delete,
    Play,
}

impl SelectInput {
    fn action(&self) -> Option<SelectAction> {
        if self.back {
            Some(SelectAction::Back)
        } else if self.create {
            Some(SelectAction::Create)
        } else if self.delete {
            Some(SelectAction::Delete)
        } else if self.play {
            Some(SelectAction::Play)
        } else {
            None
        }
    }
}

fn draw_native_select(
    ctx: &egui::Context,
    rows: Option<&[CharacterListItem]>,
    game_data: &GameData,
    selected: Option<usize>,
    can_create: bool,
) -> SelectInput {
    let mut input = SelectInput::default();
    entry_window(ctx, "Character Select")
        .anchor(egui::Align2::RIGHT_TOP, [-24.0, 30.0])
        .show(ctx, |ui| {
            let mut play = false;
            if rows.is_none() {
                ui.label("Loading characters…");
            } else if let Some(characters) = rows.filter(|rows| !rows.is_empty()) {
                egui::ScrollArea::vertical()
                    .max_height(ctx.input(|input| input.screen_rect().height() * 0.52))
                    .show(ui, |ui| {
                        for (index, character) in characters.iter().enumerate() {
                            let label = format!(
                                "{}\nLevel: {} · {}",
                                character.info.name,
                                character.level.level,
                                character_detail(character, game_data)
                            );
                            let response = ui.add_sized(
                                [ui.available_width(), 40.0],
                                egui::SelectableLabel::new(selected == Some(index), label),
                            );
                            if response.clicked() {
                                input.row = Some(index);
                            }
                            play |= response.double_clicked();
                        }
                    });
            } else {
                ui.label("No characters yet. Create one to play.");
            }
            ui.separator();
            let target = selected_target(rows.unwrap_or_default(), input.row.or(selected));
            let pending_deletion = target.is_some_and(|(_, deleting)| deleting);
            let can_play = target.is_some() && !pending_deletion;
            play |= ui.add_enabled(can_play, entry_button("Play")).clicked();
            input.create = ui
                .add_enabled(can_create, egui::Button::new("Create Character"))
                .clicked();
            input.delete = ui
                .add_enabled(
                    target.is_some(),
                    egui::Button::new(delete_label(pending_deletion)),
                )
                .clicked();
            input.back = ui.button("Back").clicked();
            input.play = ui.is_enabled() && can_play && (play || entry_enter_pressed(ctx));
        });
    input
}

#[allow(clippy::too_many_arguments)]
pub fn ui_character_select_system(
    mut commands: Commands,
    (mut create_form, mut rename_form): (
        Local<NativeCharacterCreate>,
        Local<NativeCharacterRename>,
    ),
    mut rml_state: Local<RmlCharacterSelect>,
    mut rml_ui: Option<ResMut<RmlUiPort>>,
    mut character_select_state: ResMut<CharacterSelectState>,
    mut egui_context: EguiContexts,
    query_camera: Query<Entity, With<Camera3d>>,
    character_list: Option<Res<CharacterList>>,
    asset_server: Res<AssetServer>,
    dialog_assets: Option<Res<Assets<Dialog>>>,
    ui_resources: Option<Res<UiResources>>,
    game_data: Res<GameData>,
    world_connection: Option<Res<WorldConnection>>,
    game_connection: Option<Res<GameConnection>>,
    mut character_select_events: EventWriter<CharacterSelectEvent>,
    mut message_box_events: EventWriter<MessageBoxEvent>,
) {
    let ctx = egui_context.ctx_mut();
    let has_legacy_create = ui_resources.as_ref().is_some_and(|resources| {
        dialog_assets
            .as_ref()
            .is_some_and(|assets| assets.get(&resources.dialog_create_avatar).is_some())
    });
    if character_select_state.is_added()
        || matches!(*character_select_state, CharacterSelectState::Entering)
    {
        let revision = rml_state.roster.revision;
        *rml_state = RmlCharacterSelect::default();
        rml_state.roster.revision = revision;
    }
    let view = match &*character_select_state {
        CharacterSelectState::CharacterSelect(_) => Some(SELECT_PANEL),
        CharacterSelectState::CharacterCreate if !has_legacy_create => Some(CREATE_PANEL),
        CharacterSelectState::RenameRequired { .. } => Some(RENAME_PANEL),
        _ => None,
    };
    let blocked = modal_message_box_open(ctx)
        || !ctx.input(|input| input.raw.focused)
        || rml_ui
            .as_deref()
            .is_some_and(RmlUiPort::native_pointer_blocked);
    let (mut panel, same_view, hits) = if let Some(port) = rml_ui.as_deref_mut() {
        let panel = &mut port.characters;
        let (same_view, hits) = rml_state.begin(panel, view, blocked);
        (panel.visible.then_some(panel), same_view, hits)
    } else {
        rml_state.view = None;
        rml_state.roster.last_row_click = None;
        (None, false, Vec::new())
    };
    let enabled = same_view && !blocked;
    for (view, field) in [(CREATE_PANEL, CREATE_NAME), (RENAME_PANEL, RENAME_NAME)] {
        if rml_state.view != Some(view) {
            ctx.memory_mut(|memory| memory.surrender_focus(egui::Id::new(field)));
        }
    }

    match &*character_select_state {
        CharacterSelectState::RenameRequired {
            current_name,
            error,
        } => {
            let action = if let Some(panel) = panel.as_deref_mut() {
                rename_form.show_rml(ctx, panel, current_name, *error, &hits, enabled)
            } else {
                rename_form.show(ctx, current_name, *error)
            };
            if let Some(action) = action {
                let canceled = matches!(action, RenameAction::Cancel);
                match action {
                    RenameAction::Cancel => {
                        character_select_events.send(CharacterSelectEvent::Disconnect);
                    }
                    RenameAction::Submit => {
                        if let Some(connection) = game_connection.as_deref() {
                            character_select_state.submit_rename(&rename_form.name, connection);
                        }
                    }
                }
                *rename_form = NativeCharacterRename::default();
                if canceled
                    || !matches!(
                        *character_select_state,
                        CharacterSelectState::RenameRequired { .. }
                    )
                {
                    if let Some(panel) = panel {
                        panel.visible = false;
                        ctx.memory_mut(|memory| memory.surrender_focus(egui::Id::new(RENAME_NAME)));
                    }
                }
            }
            return;
        }
        CharacterSelectState::WaitingForTitleZone { .. } => {
            entry_window(ctx, "Loading selection scene…")
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.spinner();
                    if ui.button("Cancel").clicked() {
                        character_select_events.send(CharacterSelectEvent::Disconnect);
                    }
                });
            return;
        }
        _ => *rename_form = NativeCharacterRename::default(),
    }

    if view == Some(CREATE_PANEL) {
        let action = if let Some(panel) = panel.as_deref_mut() {
            create_form.show_rml(ctx, panel, &hits, enabled)
        } else {
            create_form.show(ctx)
        };
        let error = match action {
            Some(CreateAction::Back) => {
                *character_select_state = CharacterSelectState::CharacterSelect(None);
                None
            }
            Some(CreateAction::InvalidName) => {
                Some("Use 4–20 letters or digits for the character name.")
            }
            Some(CreateAction::Submit(message)) => {
                if world_connection
                    .as_ref()
                    .is_some_and(|connection| connection.client_message_tx.send(message).is_ok())
                {
                    *character_select_state = CharacterSelectState::CharacterCreating;
                    None
                } else {
                    Some("Could not send the character creation request.")
                }
            }
            None => None,
        };
        if let Some(message) = error {
            message_box_events.send(MessageBoxEvent::Show {
                message: message.into(),
                modal: true,
                ok: None,
                cancel: None,
            });
        }
        if !matches!(
            *character_select_state,
            CharacterSelectState::CharacterCreate
        ) {
            if let Some(panel) = panel {
                panel.visible = false;
                ctx.memory_mut(|memory| memory.surrender_focus(egui::Id::new(CREATE_NAME)));
            }
        }
        return;
    }

    let CharacterSelectState::CharacterSelect(mut selected) = *character_select_state else {
        return;
    };
    let rows = character_list
        .as_ref()
        .map(|list| list.characters.as_slice());
    let characters = rows.unwrap_or_default();
    let can_create =
        rows.is_some() && characters.len() < game_data.character_select_positions.len();
    let input = if let Some(panel) = panel.as_deref_mut() {
        let roster = &mut rml_state.roster;
        let restored = roster.restore_selection(characters, selected, same_view);
        if selected != restored {
            *character_select_state = CharacterSelectState::CharacterSelect(restored);
            selected = restored;
        }
        let input = roster.read_hits(
            characters,
            selected,
            can_create,
            &hits,
            enabled && entry_enter_pressed(ctx),
            Instant::now(),
        );
        roster.render(panel, rows, &game_data, input.row.or(selected), can_create);
        input
    } else {
        draw_native_select(ctx, rows, &game_data, selected, can_create)
    };
    let action = input.action();
    let mut row_event = input.row;
    if panel.is_some() && matches!(action, Some(SelectAction::Play | SelectAction::Delete)) {
        // Scene clicks are also queued before the event system. Reassert the
        // validated UI target immediately before an index-free Play/Delete.
        row_event = row_event.or(selected);
    }
    if let Some(slot) = row_event {
        character_select_events.send(CharacterSelectEvent::SelectCharacter(slot));
    }
    if matches!(
        action,
        Some(SelectAction::Back | SelectAction::Create | SelectAction::Play)
    ) {
        if let Some(panel) = panel {
            panel.visible = false;
        }
    }
    match action {
        Some(SelectAction::Back) => character_select_events.send(CharacterSelectEvent::Disconnect),
        Some(SelectAction::Create) => {
            *create_form = NativeCharacterCreate::default();
            if has_legacy_create {
                if let Ok(camera) = query_camera.get_single() {
                    commands.entity(camera).insert(CameraAnimation::once(
                        asset_server.load("3DDATA/TITLE/CAMERA01_CREATE01.ZMO"),
                    ));
                }
            }
            *character_select_state = CharacterSelectState::CharacterCreate;
        }
        Some(SelectAction::Delete) => {
            character_select_events.send(CharacterSelectEvent::DeleteSelected)
        }
        Some(SelectAction::Play) => {
            character_select_events.send(CharacterSelectEvent::PlaySelected)
        }
        None => {}
    }
}

#[cfg(test)]
mod tests {
    use bevy::prelude::Vec3;
    use rose_data::ZoneId;
    use rose_game_common::components::{CharacterDeleteTime, CharacterInfo, Equipment, Level};

    use super::*;

    fn character(name: &str) -> CharacterListItem {
        CharacterListItem {
            info: CharacterInfo {
                name: name.into(),
                gender: CharacterGender::Male,
                race: 0,
                birth_stone: 0,
                job: 0,
                face: 1,
                hair: 0,
                rank: 0,
                fame: 0,
                fame_b: 0,
                fame_g: 0,
                revive_zone_id: ZoneId::new(1).unwrap(),
                revive_position: Vec3::ZERO,
                unique_id: 0,
            },
            level: Level::default(),
            equipment: Equipment::new(),
            delete_time: None,
        }
    }

    #[test]
    fn refreshed_roster_keeps_selected_name_and_rejects_stale_row_hits() {
        let mut rows = [character("First"), character("Second")];
        let mut roster = DisplayedRoster::default();
        roster.record(&rows, Some(1));
        let hits = [row_id(roster.revision, 1)];
        let now = Instant::now();
        let first = roster.read_hits(&rows, Some(1), true, &hits, false, now);
        assert_eq!((first.row, first.action()), (Some(1), None));

        rows.swap(0, 1);
        assert_eq!(roster.restore_selection(&rows, Some(1), true), Some(0));
        // Same displayed ID now denotes a different name at slot 1.
        let stale = roster.read_hits(&rows, Some(0), true, &hits, false, now);
        assert_eq!((stale.row, stale.action()), (None, None));
        roster.record(&rows, Some(0));
        // A hit from the old DOM must still be ignored after publishing the refresh.
        let stale = roster.read_hits(&rows, Some(0), true, &hits, false, now);
        assert_eq!((stale.row, stale.action()), (None, None));
        assert_eq!(roster.restore_selection(&rows, Some(1), false), Some(0));
        assert_eq!(roster.restore_selection(&rows, Some(1), true), Some(1));
    }

    #[test]
    fn roster_uses_literal_names_and_numeric_row_ids() {
        let rows = [character("<name> & {{bind}} \"quote\"\0")];
        let markup = roster_markup(Some(&rows), 3);
        assert!(markup.contains("id=\"characters-row-3-0\""));
        assert!(
            markup.contains("&lt;name&gt; &amp; &#123;&#123;bind&#125;&#125; &quot;quote&quot;�")
        );
        assert!(!markup.contains("<name>"));
    }

    #[test]
    fn double_click_enter_and_play_resolve_to_one_action() {
        let rows = [character("Player")];
        let mut roster = DisplayedRoster::default();
        roster.record(&rows, Some(0));
        roster.record(&rows, Some(0));
        let row_id = row_id(roster.revision, 0);
        let now = Instant::now();
        let click = roster.read_hits(
            &rows,
            Some(0),
            true,
            std::slice::from_ref(&row_id),
            false,
            now,
        );
        assert_eq!((click.row, click.action()), (Some(0), None));
        let repeat = roster.read_hits(
            &rows,
            Some(0),
            true,
            std::slice::from_ref(&row_id),
            false,
            now + Duration::from_millis(100),
        );
        assert_eq!(
            (repeat.row, repeat.action()),
            (Some(0), Some(SelectAction::Play))
        );
        let third = roster.read_hits(
            &rows,
            Some(0),
            true,
            std::slice::from_ref(&row_id),
            false,
            now + Duration::from_millis(180),
        );
        assert_eq!(third.action(), None);
        let combined = roster.read_hits(
            &rows,
            Some(0),
            true,
            &[row_id, "characters-select-play".into()],
            true,
            now + Duration::from_millis(230),
        );
        assert_eq!(
            (combined.row, combined.action()),
            (Some(0), Some(SelectAction::Play))
        );
    }

    #[test]
    fn deletion_blocks_play_and_stale_undo_without_changing_slot_limit() {
        let mut rows = [character("Player")];
        rows[0].delete_time = Some(CharacterDeleteTime::new());
        let mut roster = DisplayedRoster::default();
        roster.record(&rows, Some(0));
        roster.record(&rows, Some(0));
        let row = row_id(roster.revision, 0);
        let now = Instant::now();
        let blocked = roster.read_hits(
            &rows,
            Some(0),
            false,
            &[
                row.clone(),
                row,
                "characters-select-create".into(),
                "characters-select-play".into(),
            ],
            true,
            now,
        );
        assert_eq!(blocked.action(), None);
        let delete = ["characters-select-delete".into()];
        assert_eq!(
            roster
                .read_hits(&rows, Some(0), false, &delete, false, now)
                .action(),
            Some(SelectAction::Delete)
        );
        rows[0].delete_time = None;
        assert_eq!(
            roster
                .read_hits(&rows, Some(0), false, &delete, false, now)
                .action(),
            None
        );
        roster.record(&rows, Some(0));
        assert_eq!(
            roster
                .read_hits(&rows, Some(0), false, &delete, false, now)
                .action(),
            None
        );
    }

    #[test]
    fn leaving_selection_hides_the_panel_and_clears_the_double_click() {
        let mut panel = Panel::default();
        panel.ready = true;
        let mut state = RmlCharacterSelect::default();
        assert!(!state.begin(&mut panel, Some(SELECT_PANEL), false).0);
        assert!(panel.visible);
        assert!(state.begin(&mut panel, Some(SELECT_PANEL), false).0);
        state.roster.last_row_click = Some((0, Instant::now()));
        assert!(!state.begin(&mut panel, None, false).0);
        assert!(!panel.visible);
        assert!(state.roster.last_row_click.is_none());
    }

    #[test]
    fn native_creator_wraps_presets_and_keeps_name_validation() {
        let mut form = NativeCharacterCreate::default();
        form.change_preset("characters-create-face-prev");
        assert_eq!(form.face, FACE_COUNT - 1);
        form.change_preset("characters-create-gender-next");
        form.change_preset("characters-create-hair-prev");
        assert!(form.female);
        assert_eq!(form.hair, FEMALE_HAIR_STYLES.len() - 1);
        form.change_preset("characters-create-gender-prev");
        assert!(!form.female);
        assert_eq!(form.hair, MALE_HAIR_STYLES.len() - 1);
        for name in ["abc", "Ab_cd", "Élodie", "abcdefghijklmnopqrstu"] {
            form.name = name.into();
            assert!(matches!(form.submit(), CreateAction::InvalidName));
        }
        form.name = "  Player123  ".into();
        let CreateAction::Submit(ClientMessage::CreateCharacter {
            name,
            face: 162,
            hair: 185,
            gender: CharacterGender::Male,
            ..
        }) = form.submit()
        else {
            panic!("the existing native form should submit the chosen presets");
        };
        assert_eq!(name, "Player123");
    }
}
