use std::{collections::HashMap, fmt::Write};

use bevy::{
    ecs::system::SystemParam,
    prelude::{Entity, Query, Res, ResMut, With},
    window::{CursorGrabMode, PrimaryWindow, Window},
};

use super::{
    affinity_status, care_hint, egui, equipment_name, item_label, setting_label, source_label,
    Confirmation, ConfirmationChoice, Control, EguiContexts, GameConnection, InventoryPageType,
    ItemReference, ItemSlot, ItemType, Panel, PanelView, PetData, PetEquipmentSlot, PetSkillKind,
    PetState, Roster, Source, SourceUse, Target, TimedPet, UiStateWindows, EQUIPMENT_LABELS,
};
use crate::{
    resources::{UiResources, UiSpriteSheetType},
    rmlui::{edit_in_box, push_escaped_text, Panel as RmlPanel, RmlUiPort, SlotVisual},
    ui::{native_ui_blocks_rml_pointer, ui_add_item_tooltip, UiStateDragAndDrop},
};

const NAME_EDITOR: &str = "pets-name-editor";
const MAIN_SCROLL: &str = "pets-scroll";
const PICKER_SCROLL: &str = "pets-picker-scroll";

#[derive(SystemParam)]
pub(in crate::rosebrowser_features) struct Inputs<'w, 's> {
    port: Option<ResMut<'w, RmlUiPort>>,
    dnd: Option<Res<'w, UiStateDragAndDrop>>,
    art: Option<Res<'w, UiResources>>,
    window: Query<'w, 's, (Entity, &'static Window), With<PrimaryWindow>>,
}

impl Inputs<'_, '_> {
    pub(super) fn hide(&mut self, state: &mut State, egui: &mut EguiContexts) {
        if let Some(port) = self.port.as_deref_mut() {
            port.pets.visible = false;
            port.pets.take_clicks();
        }
        if !state.actions.is_empty() {
            if let Some(ctx) = self
                .window
                .get_single()
                .ok()
                .and_then(|(window, _)| egui.try_ctx_for_window_mut(window))
            {
                blur_name(ctx);
            }
        }
        *state = State::default();
    }

    pub(super) fn show(
        &mut self,
        state: &mut State,
        egui: &mut EguiContexts,
        windows: &mut UiStateWindows,
        panel: &mut Panel,
        view: &PanelView<'_>,
        connection: &GameConnection,
    ) -> bool {
        if !self.port.as_ref().is_some_and(|port| port.pets.ready) {
            self.hide(state, egui);
            return false;
        }
        if windows.menu_open {
            self.hide(state, egui);
            return true;
        }
        let Some((ctx, focused)) = self.window.get_single().ok().and_then(|(entity, window)| {
            let focused = window.focused && window.cursor.grab_mode == CursorGrabMode::None;
            Some((egui.try_ctx_for_window_mut(entity)?, focused))
        }) else {
            self.hide(state, egui);
            return true;
        };
        let Some(port) = self.port.as_deref_mut() else {
            return false;
        };
        let enabled = port.pets.visible
            && !port.native_pointer_blocked()
            && focused
            && ctx.input(|input| input.raw.focused)
            && !windows.settings_open
            && !windows.exit_open
            && !port.message_box.visible
            && !self.dnd.as_deref().is_some_and(|dnd| {
                dnd.dragged_item.is_some() || native_ui_blocks_rml_pointer(ctx, windows, dnd, port)
            });
        let pets = &mut port.pets;
        pets.visible = true;
        if state.dispatch(pets, panel, view, connection, enabled) {
            windows.pet_open = false;
            self.hide(state, egui);
        } else {
            state.draw(ctx, pets, panel, view, self.art.as_deref(), enabled);
        }
        true
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Section {
    #[default]
    Poses,
    Dances,
    Skills,
    Pouch,
}

impl Section {
    fn tabs() -> [(&'static str, Self); 4] {
        [
            ("pets-poses", Self::Poses),
            ("pets-dances", Self::Dances),
            ("pets-skills", Self::Skills),
            ("pets-pouch", Self::Pouch),
        ]
    }
}

enum Click {
    Close,
    Refresh,
    Select(Target),
    Section(Section),
    Control(Control),
    Choose(SourceUse),
    Source(Source),
    Back,
    Confirm,
    Cancel,
}

#[derive(Default)]
pub(super) struct State {
    actions: HashMap<String, Click>,
    selected: Option<Target>,
    section: Section,
    picker: Option<SourceUse>,
}

impl State {
    fn same_selection(&self, roster: &Roster) -> bool {
        match (&self.selected, roster.selected()) {
            (Some(target), Some(pet)) => target.matches(&pet.data),
            (None, None) => true,
            _ => false,
        }
    }

    fn dispatch(
        &mut self,
        ui: &mut RmlPanel,
        panel: &mut Panel,
        view: &PanelView<'_>,
        connection: &GameConnection,
        enabled: bool,
    ) -> bool {
        let same_pet = self.same_selection(&panel.roster);
        if !same_pet
            || panel.confirmation.is_some()
            || panel.pending.is_some()
            || self
                .picker
                .is_some_and(|purpose| !view.source_allowed(&panel.roster, purpose))
        {
            self.picker = None;
        }
        // Activations are delivered a frame after presentation. Resolve the visible
        // action, then check its pet, item and live guards before sending anything.
        let clicks = ui.take_clicks();
        let click = enabled
            .then(|| clicks.into_iter().find_map(|id| self.actions.remove(&id)))
            .flatten();
        self.actions.clear();
        let Some(click) = click else {
            return false;
        };
        match click {
            Click::Close => return true,
            Click::Cancel if panel.confirmation.is_some() => {
                panel.finish_confirmation(ConfirmationChoice::Cancel, connection, view.now);
            }
            Click::Confirm if panel.pending.is_none() => {
                if let Some((request, expected)) =
                    panel.confirmation.as_ref().and_then(|confirmation| {
                        view.prepare_confirmation(confirmation, &panel.roster).ok()
                    })
                {
                    panel.finish_confirmation(
                        ConfirmationChoice::Send(request, expected),
                        connection,
                        view.now,
                    );
                }
            }
            _ if panel.confirmation.is_some() || panel.pending.is_some() => {}
            Click::Back => self.picker = None,
            Click::Refresh => {
                panel.notice = None;
                panel.refresh(connection);
            }
            _ if !panel.roster.listed => {}
            Click::Select(target)
                if panel
                    .roster
                    .get(target.slot)
                    .is_some_and(|pet| target.matches(pet)) =>
            {
                panel.roster.selected = Some(target.slot);
            }
            Click::Section(section) if same_pet && panel.roster.selected().is_some() => {
                self.section = section
            }
            Click::Control(control) if same_pet => {
                if let Some(action) = view.control(&panel.roster, &control) {
                    panel.apply(action, connection);
                }
            }
            Click::Choose(purpose)
                if same_pet
                    && view.source_allowed(&panel.roster, purpose)
                    && view.sources(purpose).next().is_some() =>
            {
                self.picker = Some(purpose);
            }
            Click::Source(source) if same_pet => {
                if let Some(purpose) = self.picker {
                    if let Some(action) = view.source_action(&panel.roster, purpose, source) {
                        self.picker = None;
                        panel.apply(action, connection);
                    }
                }
            }
            _ => {}
        }
        false
    }

    fn draw(
        &mut self,
        ctx: &egui::Context,
        ui: &mut RmlPanel,
        panel: &mut Panel,
        view: &PanelView<'_>,
        art: Option<&UiResources>,
        enabled: bool,
    ) {
        self.selected = panel.roster.selected().map(|pet| (&pet.data).into());
        self.actions.insert("pets-close".into(), Click::Close);
        hidden(ui, "pets-notice", panel.notice.is_none());
        let (error, notice) = panel
            .notice
            .as_ref()
            .map_or((false, ""), |(error, text)| (*error, text.as_str()));
        ui.set_class("pets-notice", "pets-error", error);
        ui.set_text("pets-notice", notice);
        let confirming = panel.confirmation.is_some();
        hidden(ui, "pets-main", confirming || self.picker.is_some());
        hidden(ui, "pets-picker", self.picker.is_none());
        hidden(ui, "pets-confirmation", !confirming);
        if let Some(confirmation) = &mut panel.confirmation {
            self.confirmation(ctx, ui, confirmation, &panel.roster, view, enabled);
        } else {
            blur_name(ctx);
            if let Some(purpose) = self.picker {
                self.inventory_picker(ctx, ui, view, purpose, enabled);
            } else {
                self.main(ui, panel, view, art);
            }
        }
    }

    fn button(&mut self, ui: &mut RmlPanel, id: &str, action: Option<Click>) {
        ui.set_class(id, "disabled", action.is_none());
        if let Some(action) = action {
            self.actions.insert(id.to_owned(), action);
        }
    }

    fn markup_button(
        &mut self,
        markup: &mut String,
        id: &str,
        class: &str,
        label: &str,
        action: Option<Click>,
    ) {
        let disabled = if action.is_none() { " disabled" } else { "" };
        let _ = write!(
            markup,
            "<button id=\"{id}\" class=\"progression-button {class}{disabled}\"><span>"
        );
        push_escaped_text(markup, label);
        markup.push_str("</span></button>");
        if let Some(action) = action {
            self.actions.insert(id.to_owned(), action);
        }
    }

    fn main(
        &mut self,
        ui: &mut RmlPanel,
        panel: &Panel,
        view: &PanelView<'_>,
        art: Option<&UiResources>,
    ) {
        let roster = &panel.roster;
        let pending = panel.pending.is_some();
        let listed = roster.listed && !pending;
        let selected = roster.selected().filter(|_| listed);
        self.button(ui, "pets-refresh", (!pending).then_some(Click::Refresh));
        self.button(
            ui,
            "pets-hatch",
            (!pending)
                .then(|| choose(roster, view, SourceUse::Hatch))
                .flatten(),
        );
        let mut tabs = String::new();
        if listed {
            for pet in roster.slots.iter().flatten().map(|timed| &timed.data) {
                let active = if roster.selected == Some(pet.slot) {
                    " active"
                } else {
                    ""
                };
                self.markup_button(
                    &mut tabs,
                    &format!("pets-select-{}", pet.slot),
                    &format!("progression-tab pets-tab{active}"),
                    &format!("{}. {}", pet.slot + 1, pet.name),
                    Some(Click::Select(pet.into())),
                );
            }
        }
        hidden(ui, "pets-roster", tabs.is_empty());
        ui.set_markup("pets-roster", tabs);
        hidden(ui, "pets-details", selected.is_none());
        let message = if pending {
            "Waiting for the server to confirm…"
        } else if !listed {
            "No pet list received yet."
        } else if selected.is_none() {
            "You have no pets. Use Hatch an egg to choose an egg from your inventory."
        } else if roster.free_slot().is_none() {
            "All pet slots are occupied."
        } else if view.inventory.is_none() {
            "Waiting for inventory data."
        } else if view.catalog.is_none() {
            "Pet catalog unavailable. Some names and skill controls are unavailable."
        } else {
            ""
        };
        hidden(ui, "pets-status", message.is_empty());
        ui.set_text("pets-status", message);
        if let Some(pet) = selected {
            self.details(ui, roster, pet, view, art);
            self.collection(ui, roster, &pet.data, view);
        }
    }

    fn details(
        &mut self,
        ui: &mut RmlPanel,
        roster: &Roster,
        timed: &TimedPet,
        view: &PanelView<'_>,
        art: Option<&UiResources>,
    ) {
        let pet = &timed.data;
        ui.set_text("pets-name", pet.name.as_str());
        ui.set_text("pets-species", view.species(pet));
        ui.set_text("pets-state", view.pet_state(timed));
        ui.set_class(
            "pets-state",
            "pets-with-owner",
            pet.state == PetState::WithOwner,
        );
        ui.set_class("pets-portrait", "pets-cheerful", pet.mood >= 700);
        ui.set_class("pets-portrait", "pets-grumpy", pet.mood < 300);
        ui.set_text("pets-affinity", affinity_status(pet));
        // The catalog's pet progression has six affinity levels.
        let hearts = (1..=6)
            .map(|level| {
                if level <= pet.affinity {
                    "<span class=\"pets-heart-full\">♥</span>"
                } else {
                    "<span>♥</span>"
                }
            })
            .collect::<String>();
        ui.set_markup("pets-hearts", hearts);
        ui.set_text(
            "pets-mood",
            format!("{:.1} / 100", f32::from(pet.mood) / 10.0),
        );
        ui.set_property(
            "pets-mood-fill",
            "width",
            format!("{:.1}%", f32::from(pet.mood.min(1000)) / 10.0),
        );
        ui.set_text("pets-tension", format!("{} / 100", pet.tension));
        ui.set_property(
            "pets-tension-fill",
            "width",
            format!("{}%", pet.tension.min(100)),
        );
        ui.set_text("pets-leg", pet.leg_strength.to_string());
        ui.set_text("pets-explorations", pet.explorations.to_string());
        ui.set_text("pets-distance", format!("{} m", pet.distance));
        ui.set_text("pets-food", view.food_status(timed));
        ui.set_text("pets-bath-status", view.bath_status(timed));
        ui.set_text("pets-care-hint", care_hint(roster, pet));

        let active = pet.state == PetState::WithOwner;
        hidden(ui, "pets-active-actions", !active);
        for (id, command) in [
            ("pets-bath", Control::Bath),
            ("pets-explore", Control::Explore),
            ("pets-deposit", Control::Deposit),
            ("pets-withdraw", Control::Withdraw),
        ] {
            self.button(ui, id, control(roster, view, command));
        }
        hidden(ui, "pets-deposit", !active);
        hidden(ui, "pets-withdraw", pet.state != PetState::Deposited);
        hidden(ui, "pets-explore-hint", !active || view.can_explore(pet));
        for (id, purpose) in [
            ("pets-feed", SourceUse::Feed),
            ("pets-rename", SourceUse::Rename),
            ("pets-equip", SourceUse::Equip),
        ] {
            self.button(ui, id, choose(roster, view, purpose));
        }

        for slot in PetEquipmentSlot::ALL {
            let index = slot.index();
            let number = pet.equipment[index];
            ui.set_text(
                format!("pets-gear-name-{index}"),
                equipment_name(&view.game_data.items, number),
            );
            let sprite = art.and_then(|art| {
                if number == 0 {
                    return None;
                }
                let item = view
                    .game_data
                    .items
                    .get_base_item(ItemReference::new(ItemType::Material, usize::from(number)))?;
                art.get_sprite_by_index(UiSpriteSheetType::Item, item.icon_index as usize)
            });
            ui.set_text(
                format!("pets-gear-fallback-{index}"),
                if number == 0 {
                    "—"
                } else {
                    EQUIPMENT_LABELS[index]
                },
            );
            ui.set_slot(
                format!("pets-gear-art-{index}"),
                SlotVisual {
                    sprite,
                    ..Default::default()
                },
            );
            let id = format!("pets-unequip-{index}");
            hidden(ui, &id, number == 0);
            self.button(
                ui,
                &id,
                control(roster, view, Control::Unequip(slot, number)),
            );
        }
    }

    fn collection(
        &mut self,
        ui: &mut RmlPanel,
        roster: &Roster,
        pet: &PetData,
        view: &PanelView<'_>,
    ) {
        for (id, section) in Section::tabs() {
            ui.set_class(id, "active", self.section == section);
            self.actions.insert(id.into(), Click::Section(section));
        }
        let mut markup = String::new();
        match self.section {
            Section::Poses | Section::Dances => self.emotions(&mut markup, roster, pet, view),
            Section::Skills => self.skills(&mut markup, roster, pet, view),
            Section::Pouch => self.pouch(&mut markup, roster, pet, view),
        }
        ui.set_markup("pets-collection", markup);
    }

    fn emotions(
        &mut self,
        markup: &mut String,
        roster: &Roster,
        pet: &PetData,
        view: &PanelView<'_>,
    ) {
        markup.push_str("<div class=\"pets-flow\">");
        let mut any = false;
        for &id in &pet.emotions {
            let emotion = view.catalog.and_then(|db| db.get_emotion(id));
            let is_dance = emotion.is_some_and(|emotion| emotion.tab == 1);
            if is_dance != (self.section == Section::Dances) {
                continue;
            }
            any = true;
            let name =
                emotion.map_or_else(|| format!("Emotion #{id}"), |emotion| emotion.name.clone());
            self.markup_button(
                markup,
                &format!("pets-emotion-{id}"),
                "pets-button",
                &name,
                control(roster, view, Control::PerformEmotion(id)),
            );
        }
        if !any {
            markup.push_str(if self.section == Section::Dances {
                "<div class=\"pets-note\">No learned dances.</div>"
            } else {
                "<div class=\"pets-note\">No learned poses.</div>"
            });
        }
        markup.push_str("</div>");
        self.markup_button(
            markup,
            "pets-learn-emotion",
            "pets-button",
            SourceUse::LearnEmotion.label(),
            choose(roster, view, SourceUse::LearnEmotion),
        );
    }

    fn skills(
        &mut self,
        markup: &mut String,
        roster: &Roster,
        pet: &PetData,
        view: &PanelView<'_>,
    ) {
        for skill in view.catalog.into_iter().flat_map(|db| &db.skills) {
            let learned = pet.skills.iter().find(|state| state.id == skill.id);
            row_text(markup, &skill.name, &skill.description);
            if let Some(state) = learned {
                if skill.kind.has_setting() {
                    self.markup_button(
                        markup,
                        &format!("pets-skill-{id}", id = skill.id),
                        "pets-button pets-row-button",
                        &setting_label(skill.kind, state.setting),
                        control(roster, view, Control::SetSkill(skill.id, state.setting)),
                    );
                } else {
                    markup.push_str("<div class=\"pets-note\">Learned</div>");
                }
            } else {
                let _ = write!(
                    markup,
                    "<div class=\"pets-note\">Needs affinity {}</div>",
                    skill.required_affinity
                );
            }
            markup.push_str("</div>");
        }
        for state in pet
            .skills
            .iter()
            .filter(|state| view.catalog.and_then(|db| db.get_skill(state.id)).is_none())
        {
            row_text(
                markup,
                &format!("Skill #{}", state.id),
                &format!("Setting {}", state.setting),
            );
            markup.push_str("</div>");
        }
        markup.push_str("<div class=\"pets-flow\">");
        self.markup_button(
            markup,
            "pets-learn-skill",
            "pets-button",
            SourceUse::LearnSkill.label(),
            choose(roster, view, SourceUse::LearnSkill),
        );
        if view.knows(pet, PetSkillKind::Peddler) {
            self.markup_button(
                markup,
                "pets-sell",
                "pets-button",
                SourceUse::Sell.label(),
                choose(roster, view, SourceUse::Sell),
            );
        }
        markup.push_str("</div>");
    }

    fn pouch(&mut self, markup: &mut String, roster: &Roster, pet: &PetData, view: &PanelView<'_>) {
        let pouch = roster.pouch(pet);
        if pouch.is_empty() && !view.knows(pet, PetSkillKind::Pouch) {
            markup.push_str(
                "<div class=\"pets-note\">Teach your pet the Pouch skill to carry items.</div>",
            );
            return;
        }
        if pouch.is_empty() {
            markup.push_str("<div class=\"pets-note\">No pouch contents received yet.</div>");
        } else {
            let _ = write!(
                markup,
                "<div class=\"pets-note\">{} / {} slots in use</div>",
                pouch.iter().flatten().count(),
                pouch.len()
            );
        }
        for (index, item) in pouch
            .iter()
            .enumerate()
            .filter_map(|(index, item)| Some((index as u8, item.as_ref()?)))
        {
            row_text(
                markup,
                &item_label(&view.game_data.items, item),
                &format!("Slot {}", index + 1),
            );
            self.markup_button(
                markup,
                &format!("pets-pouch-take-{index}"),
                "pets-button pets-row-button",
                "Take",
                control(roster, view, Control::PouchTake(index, item.clone())),
            );
            markup.push_str("</div>");
        }
        self.markup_button(
            markup,
            "pets-pouch-put",
            "pets-button",
            SourceUse::PouchPut.label(),
            choose(roster, view, SourceUse::PouchPut),
        );
    }

    fn inventory_picker(
        &mut self,
        ctx: &egui::Context,
        ui: &mut RmlPanel,
        view: &PanelView<'_>,
        purpose: SourceUse,
        enabled: bool,
    ) {
        ui.set_text("pets-picker-title", purpose.label());
        self.actions.insert("pets-picker-back".into(), Click::Back);
        let mut markup = String::new();
        for (slot, item) in view.sources(purpose) {
            let Some(id) = source_id(slot) else { continue };
            if enabled && ui.hovered_in_scroll(ctx, &id, PICKER_SCROLL) {
                egui::show_tooltip_at_pointer(ctx, egui::Id::new(&id), |ui| {
                    ui_add_item_tooltip(ui, view.game_data, None, item)
                });
            }
            self.markup_button(
                &mut markup,
                &id,
                "pets-button pets-source",
                &source_label(&view.game_data.items, slot, item),
                Some(Click::Source(Source {
                    slot,
                    item: item.clone(),
                })),
            );
        }
        if markup.is_empty() {
            markup.push_str(
                "<div class=\"pets-note\">No matching item in your regular inventory.</div>",
            );
        }
        ui.set_markup("pets-picker-list", markup);
    }

    fn confirmation(
        &mut self,
        ctx: &egui::Context,
        ui: &mut RmlPanel,
        confirmation: &mut Confirmation,
        roster: &Roster,
        view: &PanelView<'_>,
        enabled: bool,
    ) {
        let (button, prompt) = confirmation.prompt();
        ui.set_text("pets-confirm-title", prompt);
        ui.set_text("pets-confirm-label", button);
        self.actions.insert("pets-cancel".into(), Click::Cancel);
        let name = confirmation.name_mut();
        hidden(ui, "pets-name-row", name.is_none());
        if let Some(name) = name {
            draw_name(ctx, ui, name, enabled);
        } else {
            blur_name(ctx);
        }
        let source = confirmation.source();
        hidden(ui, "pets-confirm-source", source.is_none());
        if let Some(source) = source {
            ui.set_text(
                "pets-confirm-source",
                source_label(&view.game_data.items, source.slot, &source.item),
            );
            if enabled && ui.hovered_in_scroll(ctx, "pets-confirm-source", "pets-confirm-scroll") {
                egui::show_tooltip_at_pointer(ctx, egui::Id::new("pets-confirm-source"), |ui| {
                    ui_add_item_tooltip(ui, view.game_data, None, &source.item);
                });
            }
        }
        let prepared = view.prepare_confirmation(confirmation, roster);
        hidden(ui, "pets-confirm-error", prepared.is_ok());
        ui.set_text(
            "pets-confirm-error",
            prepared.as_ref().err().copied().unwrap_or(""),
        );
        self.button(
            ui,
            "pets-confirm",
            prepared.is_ok().then_some(Click::Confirm),
        );
    }
}

fn hidden(ui: &mut RmlPanel, id: &str, hide: bool) {
    ui.set_class(id, "progression-hidden", hide);
}

fn choose(roster: &Roster, view: &PanelView<'_>, purpose: SourceUse) -> Option<Click> {
    (view.source_allowed(roster, purpose) && view.sources(purpose).next().is_some())
        .then_some(Click::Choose(purpose))
}

fn control(roster: &Roster, view: &PanelView<'_>, command: Control) -> Option<Click> {
    view.control(roster, &command)
        .map(|_| Click::Control(command))
}

fn source_id(slot: ItemSlot) -> Option<String> {
    let ItemSlot::Inventory(page, index) = slot else {
        return None;
    };
    let page = match page {
        InventoryPageType::Equipment => "equipment",
        InventoryPageType::Consumables => "consumables",
        InventoryPageType::Materials => "materials",
        InventoryPageType::Vehicles => "vehicles",
        InventoryPageType::ItemMall => return None,
    };
    Some(format!("pets-source-{page}-{index}"))
}

fn row_text(markup: &mut String, name: &str, detail: &str) {
    markup.push_str(
        "<div class=\"pets-row\"><div class=\"pets-row-text\"><div class=\"pets-row-title\">",
    );
    push_escaped_text(markup, name);
    markup.push_str("</div><div class=\"pets-note\">");
    push_escaped_text(markup, detail);
    markup.push_str("</div></div>");
}

fn blur_name(ctx: &egui::Context) {
    ctx.memory_mut(|memory| memory.surrender_focus(egui::Id::new(NAME_EDITOR)));
}

fn draw_name(ctx: &egui::Context, ui: &mut RmlPanel, name: &mut String, enabled: bool) {
    let id = egui::Id::new(NAME_EDITOR);
    let hovered = ui.hovered() == Some(NAME_EDITOR);
    if !enabled || (!hovered && ctx.input(|input| input.pointer.any_pressed())) {
        blur_name(ctx);
    }
    let rect = ui
        .rect(NAME_EDITOR)
        .filter(|_| enabled && (hovered || ctx.memory(|memory| memory.has_focus(id))));
    let mut focused = false;
    if let Some(rect) = rect {
        focused = edit_in_box(
            ctx,
            id,
            rect,
            true,
            egui::TextEdit::singleline(name)
                .char_limit(16)
                .hint_text("Pet name"),
        )
        .has_focus();
    } else {
        blur_name(ctx);
    }
    hidden(ui, "pets-name-value", rect.is_some());
    ui.set_text(
        "pets-name-value",
        if name.is_empty() {
            "Pet name"
        } else {
            name.as_str()
        },
    );
    ui.set_class(NAME_EDITOR, "pets-focused", focused);
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::rosebrowser_features::pets::tests::pet;

    #[test]
    fn rejects_pet_actions_after_selection_or_slot_identity_changes() {
        let original = pet(0, "Ronya", PetState::WithOwner);
        let other = pet(1, "Toma", PetState::Deposited);
        let mut roster = Roster::default();
        roster.replace(&[original.clone(), other], Duration::ZERO);
        let state = State {
            selected: Some((&original).into()),
            ..Default::default()
        };
        assert!(state.same_selection(&roster));
        roster.selected = Some(1);
        assert!(!state.same_selection(&roster));
        roster.selected = Some(0);
        roster.store(&pet(0, "Rin", PetState::WithOwner), Duration::ZERO);
        assert!(!state.same_selection(&roster));
    }

    #[test]
    fn picker_ids_are_regular_inventory_slots_and_labels_are_literal() {
        let slot = ItemSlot::Inventory(InventoryPageType::Materials, 11);
        let id = source_id(slot).unwrap();
        assert_eq!(id, "pets-source-materials-11");
        assert!(source_id(ItemSlot::Inventory(InventoryPageType::ItemMall, 11)).is_none());
        let mut state = State::default();
        let mut markup = String::new();
        state.markup_button(&mut markup, &id, "pets-button", "<b>&{{name}}\0", None);
        assert!(markup.contains("<span>&lt;b&gt;&amp;&#123;&#123;name&#125;&#125;�</span>"));
        assert!(!state.actions.contains_key(&id));
    }
}
