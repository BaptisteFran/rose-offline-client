use std::{
    collections::HashMap,
    fmt::{Display, Write},
    ops::RangeInclusive,
    str::FromStr,
};

use bevy::{
    ecs::system::SystemParam,
    prelude::{Res, ResMut},
};
use bevy_egui::{egui, EguiContexts};
use rose_data::Item;

use crate::{
    resources::{GameData, UiSprite},
    rmlui::{edit_in_box, push_escaped_text, Panel, RmlUiPort, SlotVisual},
    ui::{native_ui_blocks_rml_pointer, ui_add_item_tooltip, UiStateDragAndDrop, UiStateWindows},
};

use super::{
    command::QueryKind,
    form::{Form, Group},
    panel::{GameCatalogs, Tab},
    AdminAccess, AdminPanel, Intent,
};

const CONTENT: &str = "admin-panel-content";
const SCROLL: &str = "admin-panel-scroll";
const BROWSE: &str = "admin-panel-browse";
const CONFIRMATION: &str = "admin-panel-confirmation";
const COMMAND: &str = "admin-panel-confirm-command";
const CLOSE: &str = "admin-panel-close";
const CANCEL: &str = "admin-panel-cancel";
const CONFIRM: &str = "admin-panel-confirm";
const DETAILS: &str = "admin-panel-details";
const MAP: &str = "admin-panel-map-surface";
const MAP_IMAGE: &str = "admin-panel-map-image";
const MAP_POINT: &str = "admin-panel-map-point";
const ITEM_PREVIEW: &str = "admin-panel-item-preview";

#[derive(SystemParam)]
pub(super) struct Inputs<'w> {
    port: Option<ResMut<'w, RmlUiPort>>,
    windows: Option<Res<'w, UiStateWindows>>,
    dnd: Option<Res<'w, UiStateDragAndDrop>>,
}

impl Inputs<'_> {
    pub(super) fn hide(&mut self, state: &mut State, egui: &mut EguiContexts) {
        if state.editor.is_some() {
            state.blur(egui.ctx_mut());
        }
        *state = State::default();
        if let Some(port) = self.port.as_deref_mut() {
            let ui = &mut port.admin_panel;
            if ui.ready {
                // No dynamic fields have been queued on this path. Clear the dismissed
                // catalog now rather than replacing it mid-frame after a request failed.
                ui.set_structure(CONTENT, String::new(), Vec::new());
            }
            hide(ui);
        }
    }

    pub(super) fn show(
        &mut self,
        state: &mut AdminPanel,
        access: &AdminAccess<'_, '_>,
        egui: &mut EguiContexts,
        catalogs: Option<&GameCatalogs<'_>>,
        now: std::time::Instant,
    ) -> bool {
        let Some(port) = self
            .port
            .as_deref_mut()
            .filter(|port| port.admin_panel.ready)
        else {
            self.hide(&mut state.rml, egui);
            return false;
        };
        let ctx = egui.ctx_mut().clone();
        let windows = self.windows.as_deref();
        if windows.is_some_and(|windows| windows.menu_open) {
            state.rml.disarm();
            state.rml.blur(&ctx);
            hide(&mut port.admin_panel);
            return true;
        }
        let blocked = port.native_pointer_blocked()
            || port.message_box.visible
            || port.settings.visible
            || port.system_menu.visible
            || !ctx.input(|input| input.raw.focused)
            || windows.is_some_and(|windows| {
                windows.exit_open
                    || windows.settings_open
                    || windows.create_clan_open
                    || windows.party_options_open
            })
            || self.dnd.as_deref().is_some_and(|dnd| {
                dnd.dragged_item.is_some()
                    || windows.is_some_and(|windows| {
                        native_ui_blocks_rml_pointer(&ctx, windows, dnd, port)
                    })
            });
        let cover = port.arua_catalog.rect("arua-catalog-window");
        let ui = &mut port.admin_panel;
        let was_visible = std::mem::replace(&mut ui.visible, true);
        let clicks = ui.take_clicks();
        let frame = Frame::new(state, catalogs.is_some());
        let action = state.rml.activate(frame, was_visible && !blocked, &clicks);
        let map_pixel = state.rml.map_release.take();
        let map_release =
            if was_visible && !blocked && frame.surface == Surface::Browse(Tab::Maps, true) {
                capture_map_release(&ctx, ui)
            } else {
                None
            };
        if blocked || !was_visible {
            state.rml.disarm();
            state.rml.blur(&ctx);
        }
        let click = match action {
            Activation::Close => {
                state.close();
                state.rml.blur(&ctx);
                hide(ui);
                return true;
            }
            Activation::Confirm | Activation::Cancel => {
                state.handle(
                    if action == Activation::Confirm {
                        Intent::Confirm
                    } else {
                        Intent::Cancel
                    },
                    access,
                    now,
                );
                None
            }
            Activation::Tab(tab) if tab != state.view.tab => {
                state.rml.disarm();
                state.rml.blur(&ctx);
                state.view.tab = tab;
                None
            }
            Activation::Control(id) => Some(id),
            _ => None,
        };
        if !state.open {
            state.rml.blur(&ctx);
            hide(ui);
            return true;
        }
        let mut layout_changed = false;
        if state.confirmation.is_none() {
            let can_edit = was_visible && !blocked && state.rml.presented == Some(frame);
            let support = state.is_support();
            let mut form = RmlForm::new(
                &ctx,
                ui,
                &mut state.rml,
                state.window_generation,
                can_edit,
                cover,
                click,
                map_pixel,
            );
            let command = if support {
                state.view.draw_support(&mut form, catalogs, &state.replies)
            } else if let Some(catalogs) = catalogs {
                state
                    .view
                    .draw_tab(&mut form, egui, catalogs, &state.replies)
            } else {
                form.note("Game catalogs are unavailable.");
                None
            };
            layout_changed = form.finish();
            if let Some(command) = command {
                state.handle(Intent::Request(command), access, now);
            }
        }
        if !state.open {
            state.rml.blur(&ctx);
            hide(ui);
            return true;
        }
        render_shell(state, ui);
        let next = Frame::new(state, catalogs.is_some());
        if next != frame {
            state.rml.disarm();
            state.rml.blur(&ctx);
        } else if layout_changed {
            state.rml.presented = None;
        }
        let primary_in_flight = ctx.input(|input| {
            input.pointer.primary_down()
                || input.pointer.button_released(egui::PointerButton::Primary)
        });
        state.rml.arm(next, blocked, primary_in_flight);
        if !layout_changed && state.rml.presented == Some(frame) {
            state.rml.map_release = map_release;
        }
        true
    }
}

fn hide(ui: &mut Panel) {
    if ui.visible {
        ui.set_text(COMMAND, "");
        ui.set_text("admin-panel-notice", "");
    }
    ui.visible = false;
    ui.raise_requested = false;
    ui.take_clicks();
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Surface {
    Browse(Tab, bool),
    Support,
    Confirm,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Frame {
    generation: u64,
    surface: Surface,
    waiting: Option<QueryKind>,
}

impl Frame {
    fn new(state: &AdminPanel, catalogs: bool) -> Self {
        Self {
            generation: state.window_generation,
            surface: if state.confirmation.is_some() {
                Surface::Confirm
            } else if state.is_support() {
                Surface::Support
            } else {
                Surface::Browse(state.view.tab, catalogs)
            },
            waiting: if state.confirmation.is_none()
                && (state.is_support() || matches!(state.view.tab, Tab::Players | Tab::Rates))
            {
                state.replies.waiting()
            } else {
                None
            },
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Activation<'a> {
    None,
    Close,
    Tab(Tab),
    Control(&'a str),
    Confirm,
    Cancel,
}

#[derive(Default)]
pub(super) struct State {
    presented: Option<Frame>,
    map_release: Option<egui::Vec2>,
    choice: Option<&'static str>,
    editor: Option<Editor>,
    numbers: HashMap<&'static str, String>,
}

impl State {
    pub(super) fn close(&mut self) {
        self.disarm();
        self.numbers.clear();
    }

    pub(super) fn disarm(&mut self) {
        self.presented = None;
        self.map_release = None;
        self.choice = None;
    }

    fn blur(&mut self, ctx: &egui::Context) {
        if let Some(editor) = self.editor.take() {
            ctx.memory_mut(|mem| mem.surrender_focus(editor.id));
            // Remove the previous-frame hit region before RmlUi processes this frame's wheel/clicks.
            egui::Area::new(editor.id.with("rmlui-editor"))
                .order(egui::Order::Background)
                .fixed_pos(ctx.screen_rect().min)
                .constrain(false)
                .interactable(false)
                .enabled(false)
                .show(ctx, |_| {});
        }
    }

    fn activate<'a>(&self, frame: Frame, enabled: bool, clicks: &'a [String]) -> Activation<'a> {
        if !enabled || self.presented != Some(frame) {
            return Activation::None;
        }
        // Close/cancel wins over a command in the same event batch. Never replay a second click on a new surface.
        if clicks.iter().any(|id| id == CLOSE) {
            return Activation::Close;
        }
        match frame.surface {
            Surface::Confirm => {
                if clicks.iter().any(|id| id == CANCEL) {
                    Activation::Cancel
                } else if clicks.iter().any(|id| id == CONFIRM) {
                    Activation::Confirm
                } else {
                    Activation::None
                }
            }
            Surface::Support => match clicks.first() {
                Some(id) => Activation::Control(id),
                None => Activation::None,
            },
            Surface::Browse(_, catalogs) => {
                let Some(id) = clicks.first().map(String::as_str) else {
                    return Activation::None;
                };
                if let Some((tab, _, _)) = Tab::ALL.into_iter().find(|(_, button, _)| id == *button)
                {
                    Activation::Tab(tab)
                } else if catalogs && !matches!(id, CONFIRM | CANCEL) {
                    Activation::Control(id)
                } else {
                    Activation::None
                }
            }
        }
    }

    fn arm(&mut self, frame: Frame, blocked: bool, primary_in_flight: bool) {
        // A release from a press that began before the new surface was shown is not a new activation.
        self.presented =
            (!blocked && (self.presented == Some(frame) || !primary_in_flight)).then_some(frame);
    }
}

#[derive(Clone, Copy)]
struct Editor {
    field: &'static str,
    id: egui::Id,
}

fn render_shell(state: &AdminPanel, ui: &mut Panel) {
    let confirming = state.confirmation.is_some();
    hidden(ui, BROWSE, confirming);
    hidden(ui, CONFIRMATION, !confirming);
    ui.set_text("admin-panel-confirm-title", state.confirmation_title());
    ui.set_text(
        COMMAND,
        state
            .confirmation
            .as_ref()
            .map_or("", |prepared| prepared.text.as_str()),
    );
    ui.set_text("admin-panel-title", state.title());
    let support = state.is_support();
    for (tab, id, _) in Tab::ALL {
        hidden(ui, id, support && tab != Tab::Commands);
        ui.set_class(
            id,
            "active",
            tab == if support {
                Tab::Commands
            } else {
                state.view.tab
            },
        );
    }
    let notice = match (state.replies.error, state.feedback) {
        (Some(error), Some(feedback)) => format!("{error}\n{feedback}"),
        (Some(text), None) | (None, Some(text)) => text.to_owned(),
        _ => String::new(),
    };
    hidden(ui, "admin-panel-notice", confirming || notice.is_empty());
    ui.set_text("admin-panel-notice", notice);
}

fn hidden(ui: &mut Panel, id: &str, hidden: bool) {
    ui.set_class(id, "progression-hidden", hidden);
}

fn capture_map_release(ctx: &egui::Context, ui: &Panel) -> Option<egui::Vec2> {
    // Host activations arrive next frame with an ID, not coordinates. Save the
    // release in the image box from the same layout the host will feed it to.
    let rect = ui.rect(MAP)?;
    let clip = ui
        .scrolled_hit_rect(MAP, SCROLL)?
        .intersect(ctx.screen_rect());
    ctx.input(|input| {
        let mut releases = input.events.iter().filter_map(|event| match event {
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                ..
            } => Some(*pos),
            _ => None,
        });
        let pos = releases.next()?;
        if releases.next().is_some() {
            return None;
        }
        map_uv(rect, clip, pos)
    })
}

fn map_uv(rect: egui::Rect, clip: egui::Rect, pos: egui::Pos2) -> Option<egui::Vec2> {
    (rect.is_positive() && clip.is_positive() && clip.contains(pos))
        .then(|| (pos - rect.min) / rect.size())
}

struct RmlForm<'a> {
    ctx: &'a egui::Context,
    ui: &'a mut Panel,
    state: &'a mut State,
    generation: u64,
    enabled: bool,
    cover: Option<egui::Rect>,
    click: Option<&'a str>,
    map_release: Option<egui::Vec2>,
    markup: String,
    boxes: Vec<String>,
    invalid: bool,
    editor_drawn: bool,
    layout_changed: bool,
}

impl<'a> RmlForm<'a> {
    fn new(
        ctx: &'a egui::Context,
        ui: &'a mut Panel,
        state: &'a mut State,
        generation: u64,
        enabled: bool,
        cover: Option<egui::Rect>,
        click: Option<&'a str>,
        map_release: Option<egui::Vec2>,
    ) -> Self {
        Self {
            ctx,
            ui,
            state,
            generation,
            enabled,
            cover,
            click,
            map_release,
            markup: String::new(),
            boxes: Vec::new(),
            invalid: false,
            editor_drawn: false,
            layout_changed: false,
        }
    }

    fn finish(self) -> bool {
        if !self.editor_drawn {
            self.state.blur(self.ctx);
        }
        self.ui.set_structure(CONTENT, self.markup, self.boxes);
        self.layout_changed
    }

    fn edit(
        &mut self,
        field: &'static str,
        label: &str,
        hint: &str,
        value: &mut String,
        limit: usize,
    ) {
        let id = dom_id(field);
        let value_id = format!("{id}-value");
        self.markup.push_str("<div class=\"admin-edit-row\">");
        if !label.is_empty() {
            element(&mut self.markup, "admin-label", label);
        }
        let _ = write!(
            self.markup,
            "<button id=\"{id}\" class=\"admin-field\" aria-label=\""
        );
        push_escaped_text(
            &mut self.markup,
            if label.is_empty() { hint } else { label },
        );
        let _ = write!(self.markup, "\"><span id=\"{value_id}\" /></button></div>");
        self.boxes.push(id.clone());
        let editor_id = egui::Id::new(("admin-panel-editor", self.generation, field));
        let rect = self
            .enabled
            .then(|| self.editor_rect(&id, editor_id))
            .flatten();
        let start = self.click == Some(id.as_str()) && rect.is_some();
        let keep = self
            .state
            .editor
            .is_some_and(|editor| editor.id == editor_id)
            && self.ctx.memory(|mem| mem.has_focus(editor_id));
        let mut drawn = false;
        let mut focused = false;
        if let Some(rect) = rect.filter(|_| start || keep) {
            if start && !keep {
                self.state.blur(self.ctx);
                self.state.editor = Some(Editor {
                    field,
                    id: editor_id,
                });
                if !label.is_empty() {
                    // Like DragValue, start a numeric edit with the old value selected.
                    let mut edit =
                        egui::TextEdit::load_state(self.ctx, editor_id).unwrap_or_default();
                    edit.set_ccursor_range(Some(egui::text::CCursorRange::two(
                        Default::default(),
                        egui::epaint::text::cursor::CCursor::new(value.chars().count()),
                    )));
                    edit.store(self.ctx, editor_id);
                }
                self.ctx.memory_mut(|mem| mem.request_focus(editor_id));
                self.ui.raise_requested = true;
            }
            // The RmlUi hit activates this one native editor. Every other field is
            // drawn by RmlUi, so inactive fields never intercept scrolling or other windows.
            let response = edit_in_box(
                self.ctx,
                editor_id,
                rect,
                true,
                egui::TextEdit::singleline(value)
                    .hint_text(hint)
                    .char_limit(limit)
                    .text_color(egui::Color32::from_rgb(245, 237, 218)),
            );
            drawn = true;
            focused = response.has_focus();
            self.editor_drawn = true;
        }
        self.ui.set_text(
            &value_id,
            if drawn {
                ""
            } else if value.is_empty() {
                hint
            } else {
                value.as_str()
            },
        );
        self.ui.set_class(&id, "focused", focused);
        self.ui
            .set_class(&id, "placeholder", value.is_empty() && !drawn);
    }

    fn editor_rect(&self, id: &str, editor: egui::Id) -> Option<egui::Rect> {
        let rect = self.ui.rect(id)?;
        let viewport = self.ui.rect(SCROLL)?.intersect(self.ctx.screen_rect());
        let layer = self.ctx.layer_id_at(rect.center())?;
        let edit_layer = egui::LayerId::new(egui::Order::Background, editor.with("rmlui-editor"));
        // The helper paints above the Rml documents, but stays below native windows.
        // Do not keep it at an old position while the document is being moved/scrolled.
        if !viewport.contains_rect(rect)
            || self.cover.is_some_and(|cover| cover.intersects(rect))
            || (layer != egui::LayerId::background() && layer != edit_layer)
            || self.ctx.input(|input| {
                input.events.iter().any(|event| match event {
                    egui::Event::PointerButton {
                        pos, pressed: true, ..
                    } => !rect.contains(*pos),
                    egui::Event::Scroll(delta) => *delta != egui::Vec2::ZERO,
                    egui::Event::PointerGone => true,
                    _ => false,
                })
            })
        {
            return None;
        }
        Some(rect)
    }
}

impl Form for RmlForm<'_> {
    fn group<R>(&mut self, group: Group, draw: impl FnOnce(&mut Self) -> R) -> R {
        let open = match group {
            Group::Columns => "<div class=\"admin-columns\">",
            Group::Catalog => "<div class=\"admin-card admin-catalog\">",
            Group::Details => {
                self.boxes.push(DETAILS.into());
                "<div id=\"admin-panel-details\" class=\"admin-card admin-details\">"
            }
            Group::Actions => "<div class=\"admin-actions\">",
        };
        self.markup.push_str(open);
        let result = draw(self);
        self.markup.push_str("</div>");
        result
    }

    fn note(&mut self, text: &str) {
        element(&mut self.markup, "admin-note", text);
    }

    fn title(&mut self, text: &str) {
        element(&mut self.markup, "admin-heading", text);
    }

    fn summary(&mut self, id: &str, rows: &[(impl AsRef<str>, impl Display)]) {
        let _ = write!(
            self.markup,
            "<div class=\"admin-summary\" id=\"{}\">",
            dom_id(id)
        );
        for (label, value) in rows {
            self.markup.push_str("<div class=\"admin-summary-row\">");
            element(&mut self.markup, "admin-summary-key", label.as_ref());
            element(&mut self.markup, "admin-summary-value", &value.to_string());
            self.markup.push_str("</div>");
        }
        self.markup.push_str("</div>");
    }

    fn button(&mut self, id: &str, label: &str, enabled: bool) -> bool {
        let id = dom_id(id);
        let enabled = enabled && !self.invalid;
        button(&mut self.markup, &id, "admin-action", label, false);
        self.ui.set_class(&id, "disabled", !enabled);
        enabled && self.click == Some(id.as_str())
    }

    fn check(&mut self, id: &str, label: &str, value: &mut bool) -> bool {
        let id = dom_id(id);
        let clicked = self.click == Some(id.as_str());
        if clicked {
            *value = !*value;
            self.layout_changed = true;
        }
        let _ = write!(self.markup, "<button id=\"{id}\" class=\"progression-button admin-check\"><span class=\"admin-check-box\">✓</span><span class=\"admin-check-label\">");
        push_escaped_text(&mut self.markup, label);
        self.markup.push_str("</span></button>");
        self.ui.set_class(id, "checked", *value);
        clicked
    }

    fn text(&mut self, id: &'static str, hint: &str, value: &mut String, limit: usize) {
        self.edit(id, "", hint, value, limit);
    }

    fn labeled_text(&mut self, id: &'static str, label: &str, value: &mut String, limit: usize) {
        self.edit(id, label, "", value, limit);
    }

    fn number<T: egui::emath::Numeric + Display + FromStr>(
        &mut self,
        id: &'static str,
        label: &str,
        value: &mut T,
        range: RangeInclusive<T>,
    ) {
        let mut text = self.state.numbers.remove(id).unwrap_or_else(|| {
            // A selector (e.g. /set stat) can change the range of an existing value.
            // Match DragValue's clamping of the committed value, not of a user draft.
            if *value < *range.start() {
                *value = *range.start();
            }
            if *value > *range.end() {
                *value = *range.end();
            }
            value.to_string()
        });
        self.edit(id, label, "", &mut text, 48);
        let valid = if let Some(parsed) = parse_number(&text, &range) {
            *value = parsed;
            true
        } else {
            false
        };
        self.ui.set_class(dom_id(id), "invalid", !valid);
        if !valid {
            self.invalid = true;
            self.note(&format!(
                "{label}: enter a number from {} to {}.",
                range.start(),
                range.end()
            ));
        }
        if !valid || self.state.editor.is_some_and(|editor| editor.field == id) {
            self.state.numbers.insert(id, text);
        }
    }

    fn reset_number(&mut self, id: &'static str) {
        self.state.numbers.remove(id);
    }

    fn choose<T: Copy + PartialEq>(
        &mut self,
        id: &'static str,
        label: &str,
        value: &mut T,
        choices: &[(T, impl AsRef<str>)],
    ) {
        if id == "utility" {
            self.title(label);
            let rows: Vec<_> = choices.iter().enumerate().collect();
            if let Some(index) = self.list(
                id,
                &rows,
                "No commands.",
                |(_, (key, _))| key == value,
                |(index, (_, label))| (index.to_string(), label.as_ref().to_owned()),
            ) {
                *value = choices[index].0;
            }
            return;
        }
        let button_id = dom_id(id);
        let option_prefix = format!("{button_id}-choice-");
        let was_open = self.state.choice == Some(id);
        let clicked = self.click == Some(button_id.as_str());
        let picked = if was_open {
            self.click
                .and_then(|click| click.strip_prefix(&option_prefix))
                .and_then(|index| index.parse::<usize>().ok())
                .and_then(|index| choices.get(index))
        } else {
            None
        };
        // Inline options remain in their scroll clip, without a separate egui popup.
        if let Some((key, _)) = picked {
            *value = *key;
            self.state.choice = None;
        } else if clicked {
            self.state.choice = (!was_open).then_some(id);
        }
        let open = self.state.choice == Some(id);
        self.layout_changed |= was_open != open;
        let selected = choices
            .iter()
            .find(|(key, _)| key == value)
            .map_or("Select…", |(_, label)| label.as_ref());
        element(&mut self.markup, "admin-label", label);
        button(
            &mut self.markup,
            &button_id,
            "admin-select",
            &format!("{selected}  {}", if open { "▴" } else { "▾" }),
            open,
        );
        if open {
            self.markup
                .push_str("<div class=\"admin-choices progression-scroll\">");
            for (index, (key, label)) in choices.iter().enumerate() {
                button(
                    &mut self.markup,
                    &format!("{option_prefix}{index}"),
                    "admin-row",
                    label.as_ref(),
                    key == value,
                );
            }
            self.markup.push_str("</div>");
        }
    }

    fn list<T>(
        &mut self,
        id: &str,
        rows: &[T],
        empty: &str,
        selected: impl Fn(&T) -> bool,
        entry: impl Fn(&T) -> (String, String),
    ) -> Option<usize> {
        let id = dom_id(id);
        let _ = write!(
            self.markup,
            "<div id=\"{id}\" class=\"admin-list progression-scroll\" />"
        );
        let mut markup = String::new();
        let mut clicked = None;
        if rows.is_empty() {
            element(&mut markup, "progression-empty", empty);
        }
        for (index, row) in rows.iter().enumerate() {
            let (key, label) = entry(row);
            let row_id = format!("{id}-row-{key}");
            if self.click == Some(row_id.as_str()) {
                clicked = Some(index);
            }
            button(
                &mut markup,
                &row_id,
                "admin-row",
                &label,
                selected(row) || clicked == Some(index),
            );
        }
        self.ui.set_markup(id, markup);
        self.layout_changed |= clicked.is_some();
        clicked
    }

    fn item_preview(
        &mut self,
        game: &GameData,
        name: &str,
        sprite: Option<UiSprite>,
        item: Option<&Item>,
    ) {
        self.markup.push_str("<div id=\"admin-panel-item-preview\" class=\"admin-item-preview\"><div id=\"admin-panel-item-art\" class=\"admin-item-art\"/><div id=\"admin-panel-item-name\" class=\"admin-heading\"/></div>");
        self.boxes.push(ITEM_PREVIEW.into());
        self.ui.set_slot(
            "admin-panel-item-art",
            SlotVisual {
                sprite,
                ..SlotVisual::default()
            },
        );
        self.ui.set_text("admin-panel-item-name", name);
        if let Some(item) = item
            .filter(|_| self.enabled && self.ui.hovered_in_scroll(self.ctx, ITEM_PREVIEW, SCROLL))
        {
            egui::show_tooltip_at_pointer(self.ctx, egui::Id::new(ITEM_PREVIEW), |ui| {
                ui_add_item_tooltip(ui, game, None, item)
            });
        }
    }

    fn map_image(
        &mut self,
        texture: egui::TextureId,
        pixels: egui::Vec2,
        point: Option<egui::Vec2>,
    ) -> Option<egui::Vec2> {
        self.markup.push_str("<div id=\"admin-panel-map-surface\" aria-label=\"Choose map destination\"><div id=\"admin-panel-map-image\"/><div id=\"admin-panel-map-point\" class=\"progression-hidden\"/></div>");
        self.boxes.push(MAP.into());
        let width = self
            .ui
            .rect(DETAILS)
            .map_or(210.0, |rect| rect.width() - 22.0)
            .max(1.0);
        let size = pixels * (width / pixels.x).min(200.0 / pixels.y).min(1.0);
        self.ui
            .set_property(MAP, "width", format!("{:.3}dp", size.x));
        self.ui
            .set_property(MAP, "height", format!("{:.3}dp", size.y));
        self.ui
            .set_image(MAP_IMAGE, texture, [pixels.x as u32, pixels.y as u32]);
        let point = point
            .map(|point| point / pixels)
            .filter(|point| (0.0..=1.0).contains(&point.x) && (0.0..=1.0).contains(&point.y));
        hidden(self.ui, MAP_POINT, point.is_none());
        if let Some(point) = point {
            self.ui
                .set_property(MAP_POINT, "left", format!("{:.3}%", point.x * 100.0));
            self.ui
                .set_property(MAP_POINT, "top", format!("{:.3}%", point.y * 100.0));
        }
        let clicked = self.map_release.filter(|_| self.click == Some(MAP));
        self.layout_changed |= clicked.is_some();
        clicked.map(|uv| uv * pixels)
    }
}

fn dom_id(id: &str) -> String {
    format!("admin-panel-{id}")
}

fn parse_number<T: FromStr + PartialOrd>(text: &str, range: &RangeInclusive<T>) -> Option<T> {
    text.trim()
        .parse::<T>()
        .ok()
        .filter(|value| range.contains(value))
}

fn button(markup: &mut String, id: &str, class: &str, label: &str, active: bool) {
    markup.push_str("<button id=\"");
    push_escaped_text(markup, id);
    let _ = write!(
        markup,
        "\" class=\"progression-button {class}{}\"><span>",
        if active { " active" } else { "" }
    );
    push_escaped_text(markup, label);
    markup.push_str("</span></button>");
}

fn element(markup: &mut String, class: &str, text: &str) {
    let _ = write!(markup, "<div class=\"{class}\">");
    push_escaped_text(markup, text);
    markup.push_str("</div>");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modal_and_window_transitions_discard_old_activations() {
        let mut state = State::default();
        let browse = Frame {
            generation: 1,
            surface: Surface::Browse(Tab::Items, true),
            waiting: None,
        };
        let confirm = Frame {
            surface: Surface::Confirm,
            ..browse
        };
        let clicks = ["admin-panel-give-item".into(), CONFIRM.into()];
        state.arm(browse, false, false);
        assert_eq!(
            state.activate(browse, true, &clicks),
            Activation::Control("admin-panel-give-item")
        );
        assert_eq!(state.activate(confirm, true, &clicks), Activation::None);
        state.disarm();
        state.arm(confirm, false, true);
        assert_eq!(state.activate(confirm, true, &clicks), Activation::None);
        state.arm(confirm, false, false);
        assert_eq!(
            state.activate(confirm, true, &[CONFIRM.into()]),
            Activation::Confirm
        );
        assert_eq!(
            state.activate(confirm, false, &[CONFIRM.into()]),
            Activation::None
        );
        assert_eq!(
            state.activate(confirm, true, &[CONFIRM.into(), CANCEL.into()]),
            Activation::Cancel
        );
        assert_eq!(
            state.activate(confirm, true, &[CONFIRM.into(), CLOSE.into()]),
            Activation::Close
        );
        assert_eq!(
            state.activate(
                Frame {
                    generation: 2,
                    ..confirm
                },
                true,
                &[CONFIRM.into()]
            ),
            Activation::None
        );
    }

    #[test]
    fn map_release_keeps_its_position_in_the_full_image_not_the_clip() {
        let rect = egui::Rect::from_min_size(egui::pos2(20.0, 40.0), egui::vec2(200.0, 100.0));
        let clip = egui::Rect::from_min_max(egui::pos2(20.0, 60.0), rect.max);
        assert_eq!(
            map_uv(rect, clip, egui::pos2(70.0, 90.0)),
            Some(egui::vec2(0.25, 0.5))
        );
        assert_eq!(map_uv(rect, clip, egui::pos2(70.0, 50.0)), None);
    }

    #[test]
    fn dynamic_rows_do_not_interpolate_rml_or_bindings() {
        let mut markup = String::new();
        button(
            &mut markup,
            "admin-panel-row-3",
            "admin-row",
            "<b>& {{player}} '\"\0",
            false,
        );
        assert!(markup.contains("&lt;b&gt;&amp; &#123;&#123;player&#125;&#125; &#39;&quot;�"));
        assert!(!markup.contains("<b>"));
    }

    #[test]
    fn numeric_drafts_do_not_coerce_bad_input_to_a_different_command_value() {
        assert_eq!(parse_number(" 12 ", &(1u16..=50)), Some(12));
        assert_eq!(parse_number("0", &(1u16..=50)), None);
        assert_eq!(parse_number("51", &(1u16..=50)), None);
        assert_eq!(parse_number("", &(-10..=10)), None);
        assert_eq!(parse_number("NaN", &(f32::MIN..=f32::MAX)), None);
        assert_eq!(parse_number("inf", &(f32::MIN..=f32::MAX)), None);
    }
}
