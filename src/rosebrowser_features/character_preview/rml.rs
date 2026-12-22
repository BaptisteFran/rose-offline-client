use bevy::{
    ecs::system::SystemParam,
    prelude::{Entity, Res, ResMut},
    window::{CursorGrabMode, Window},
};

use super::{
    egui, ItemDatabase, Orbit, Session, Slot, UiResources, HEIGHT, RIDE_UNAVAILABLE, SLOTS, WIDTH,
};
use crate::{
    rmlui::{with_hit_ui, Panel, RmlUiPort, SlotVisual},
    ui::{native_ui_blocks_rml_pointer, UiStateDragAndDrop, UiStateWindows},
};

const WINDOW: &str = "character-preview-window";
const VIEW: &str = "character-preview-view";
const REMOVE: &str = "character-preview-remove-";
const PRIMARY: egui::PointerButton = egui::PointerButton::Primary;

#[derive(SystemParam)]
pub(super) struct Ui<'w> {
    port: Option<ResMut<'w, RmlUiPort>>,
    windows: Res<'w, UiStateWindows>,
    dnd: Res<'w, UiStateDragAndDrop>,
}

impl Ui<'_> {
    pub(super) fn panel(
        &mut self,
        ctx: &egui::Context,
        window: &Window,
    ) -> Option<(&mut Panel, bool)> {
        let port = self.port.as_deref_mut()?;
        let panel = &port.character_preview;
        if !panel.ready {
            return None;
        }
        let enabled = panel.visible
            && !port.native_pointer_blocked()
            && window.focused
            && window.cursor.grab_mode == CursorGrabMode::None
            && ctx.input(|input| input.raw.focused)
            && !self.windows.menu_open
            && !self.windows.settings_open
            && !self.windows.exit_open
            && !port.settings.visible
            && !port.system_menu.visible
            && !port.message_box.visible
            && self.dnd.dragged_item.is_none()
            && !native_ui_blocks_rml_pointer(ctx, &self.windows, &self.dnd, port);
        Some((&mut port.character_preview, enabled))
    }

    pub(super) fn hide(&mut self) {
        if let Some(port) = self.port.as_deref_mut() {
            hide(&mut port.character_preview);
        }
    }
}

pub(super) fn hide(panel: &mut Panel) {
    if panel.visible {
        panel.clear_image(VIEW);
    }
    panel.visible = false;
    panel.raise_requested = false;
    panel.take_clicks();
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Action {
    Close,
    Reset,
    TakeOff(Slot),
}

impl Action {
    fn from_id(id: &str) -> Option<Self> {
        match id {
            "character-preview-close" => Some(Self::Close),
            "character-preview-reset" => Some(Self::Reset),
            id => {
                let key = id.strip_prefix(REMOVE)?;
                SLOTS
                    .iter()
                    .find_map(|&(slot, _, name)| (name == key).then_some(Self::TakeOff(slot)))
            }
        }
    }
}

#[derive(Default)]
struct ControlPress {
    down: Option<Action>,
    released: Option<(Action, egui::Pos2)>,
}

impl ControlPress {
    fn keep_press_on(&mut self, hit: Option<Action>) {
        self.down = self.down.filter(|action| Some(*action) == hit);
    }

    fn button(&mut self, hit: Option<Action>, pos: egui::Pos2, pressed: bool) {
        if pressed {
            self.down = hit;
        } else {
            self.released = self
                .down
                .take()
                .filter(|action| Some(*action) == hit)
                .map(|action| (action, pos));
        }
    }

    fn take_activation(&mut self, clicks: &[String]) -> Option<(Action, egui::Pos2)> {
        // The native click is reported at presentation, a frame after we saw the release.
        // Pair it with a press in this session so a reused document cannot inherit one.
        self.released
            .take()
            .filter(|(action, _)| clicks.iter().any(|id| Action::from_id(id) == Some(*action)))
    }
}

#[derive(Default)]
pub(super) struct Input {
    controls: ControlPress,
    drag: Option<egui::Pos2>,
    previous_view_click: Option<(f64, egui::Pos2)>,
}

impl Input {
    pub(super) fn update(
        &mut self,
        ctx: &egui::Context,
        panel: &mut Panel,
        orbit: &mut Orbit,
        camera: Entity,
        enabled: bool,
    ) -> Option<Action> {
        let clicks = panel.take_clicks();
        if !enabled || panel.rect(WINDOW).is_none() {
            *self = Self::default();
            return None;
        }
        let hovered = panel.hovered();
        let control = hovered.and_then(Action::from_id).filter(|_| {
            ctx.pointer_latest_pos()
                .is_some_and(|pos| accepts_scene_pointer(ctx, pos))
        });
        let control_box = hovered.and_then(|id| panel.rect(id));
        if let Some((action, _)) =
            self.controls
                .take_activation(&clicks)
                .filter(|&(action, pos)| {
                    accepts_scene_pointer(ctx, pos)
                        && (ctx.pointer_latest_pos() != Some(pos) || control == Some(action))
                })
        {
            *self = Self::default();
            return Some(action);
        }

        self.controls.keep_press_on(control);
        let mut primary_press = None;
        for event in ctx.input(|input| input.events.clone()) {
            match event {
                egui::Event::PointerButton {
                    pos,
                    button: PRIMARY,
                    pressed,
                    ..
                } => {
                    let hit = control.filter(|_| {
                        control_box.is_some_and(|rect| rect.contains(pos))
                            && accepts_scene_pointer(ctx, pos)
                    });
                    self.controls.button(hit, pos, pressed);
                    if pressed {
                        primary_press = Some(pos);
                    }
                }
                egui::Event::PointerGone => self.controls.down = None,
                _ => {}
            }
        }
        if let Some(view) = panel
            .rect(VIEW)
            .map(|rect| rect.intersect(ctx.screen_rect()))
            .filter(|rect| rect.is_positive())
        {
            self.view(
                ctx,
                view,
                hovered == Some(VIEW),
                orbit,
                camera,
                primary_press,
            );
        } else {
            self.drag = None;
            self.previous_view_click = None;
        }
        None
    }

    fn view(
        &mut self,
        ctx: &egui::Context,
        rect: egui::Rect,
        is_top_hit: bool,
        orbit: &mut Orbit,
        camera: Entity,
        primary_press: Option<egui::Pos2>,
    ) {
        with_hit_ui(ctx, VIEW, rect, true, |ui| {
            let hovered = is_top_hit && ui.rect_contains_pointer(rect);
            if !hovered {
                self.previous_view_click = None;
            }
            let press_in_view = primary_press.is_some_and(|pos| {
                hovered && rect.contains(pos) && accepts_scene_pointer(ctx, pos)
            });
            // Capture only a primary press in the RmlUi hit box. egui retains
            // pointer ownership during the drag, including outside the window.
            let response = ui.interact_with_hovered(
                rect,
                hovered && (!ctx.input(|input| input.pointer.any_pressed()) || press_in_view),
                ui.id().with(camera),
                egui::Sense::click_and_drag(),
            );
            if let Some(pos) = primary_press {
                self.drag = (press_in_view && response.is_pointer_button_down_on()).then_some(pos);
                if self.drag.is_none() {
                    self.previous_view_click = None;
                }
            }
            let owned = self.drag.is_some();
            let released = ctx.input(|input| input.pointer.button_released(PRIMARY));
            if let (Some(previous), Some(pos)) = (self.drag, response.interact_pointer_pos()) {
                if response.dragged_by(PRIMARY) || response.drag_released_by(PRIMARY) {
                    orbit.turn(pos - previous);
                    self.drag = Some(pos);
                }
            }
            let mut reset = false;
            if released {
                let click = response
                    .interact_pointer_pos()
                    .filter(|_| owned && hovered && response.clicked_by(PRIMARY))
                    .map(|pos| (ctx.input(|input| input.time), pos));
                // egui's built-in click count also includes clicks outside this element.
                reset = self.previous_view_click.zip(click).is_some_and(
                    |((before, start), (now, end))| {
                        now - before < 0.3 && start.distance(end) <= 6.0
                    },
                );
                self.previous_view_click = click.filter(|_| !reset);
                if reset {
                    *orbit = Orbit::default();
                }
            }
            if !ctx.input(|input| input.pointer.primary_down())
                || ctx.pointer_latest_pos().is_none()
            {
                self.drag = None;
            }
            if response.hovered() && !reset {
                ui.input(|input| orbit.zoom_from_input(input));
            }
        });
    }
}

fn accepts_scene_pointer(ctx: &egui::Context, pos: egui::Pos2) -> bool {
    ctx.screen_rect().contains(pos) && ctx.layer_id_at(pos) == Some(egui::LayerId::background())
}

pub(super) fn present(
    panel: &mut Panel,
    session: &Session,
    items: &ItemDatabase,
    resources: &UiResources,
    raise: bool,
) {
    panel.visible = true;
    panel.raise_requested |= raise;
    panel.set_image(VIEW, session.viewport.texture_id, [WIDTH, HEIGHT]);
    panel.set_text("character-preview-status", RIDE_UNAVAILABLE);
    panel.set_class(
        "character-preview-status",
        "progression-hidden",
        !session.ride_unavailable,
    );
    for (slot, _, key) in SLOTS {
        let look = session.slot(slot);
        let (name, sprite) = look.content(items, resources);
        let id = format!("character-preview-slot-{key}");
        let filled = look.item.is_some();
        panel.set_class(&id, "character-preview-filled", filled);
        panel.set_class(&id, "character-preview-tried", filled && look.edited);
        panel.set_class(&id, "character-preview-removed", !filled && look.edited);
        panel.set_class(&id, "character-preview-muted", filled && look.muted);
        panel.set_text(format!("character-preview-name-{key}"), name);
        panel.set_class(format!("{REMOVE}{key}"), "progression-hidden", !filled);
        panel.set_slot(
            format!("character-preview-art-{key}"),
            SlotVisual {
                sprite,
                ..Default::default()
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delayed_click_requires_a_matching_press_and_release_from_this_session() {
        let point = egui::pos2(40.0, 40.0);
        let close = vec!["character-preview-close".to_owned()];
        let reset = vec!["character-preview-reset".to_owned()];
        let mut press = ControlPress::default();
        press.button(Some(Action::Close), point, false);
        assert_eq!(press.take_activation(&close), None);

        press.button(Some(Action::Close), point, true);
        press.button(Some(Action::Reset), point, false);
        assert_eq!(press.take_activation(&reset), None);

        press.button(Some(Action::Close), point, true);
        press.button(Some(Action::Close), point, false);
        assert_eq!(press.take_activation(&reset), None);
        assert_eq!(press.take_activation(&close), None);

        press.button(Some(Action::Close), point, true);
        press.button(Some(Action::Close), point, false);
        assert_eq!(press.take_activation(&close), Some((Action::Close, point)));
        assert_eq!(press.take_activation(&close), None);

        press.button(Some(Action::Close), point, true);
        press.keep_press_on(None); // A covering RmlUi popup takes the hit.
        press.button(Some(Action::Close), point, false);
        assert_eq!(press.take_activation(&close), None);

        press.button(Some(Action::Close), point, true);
        press = ControlPress::default(); // A new session has no press to carry over.
        press.button(Some(Action::Close), point, false);
        assert_eq!(press.take_activation(&close), None);
    }

    #[test]
    fn viewport_captures_primary_drag_and_only_resets_on_two_view_clicks() {
        let ctx = egui::Context::default();
        let rect = egui::Rect::from_min_size(egui::pos2(20.0, 20.0), egui::vec2(80.0, 120.0));
        let inside = rect.center();
        let outside = rect.right_bottom() + egui::vec2(30.0, 0.0);
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: PRIMARY,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let mut state = Input::default();
        let mut orbit = Orbit::default();
        let mut time = 0.0;
        let mut frame = |hit, press, events| {
            time += 0.05;
            let mut captured = false;
            let _ = ctx.run(
                egui::RawInput {
                    events,
                    time: Some(time),
                    ..Default::default()
                },
                |ctx| {
                    state.view(ctx, rect, hit, &mut orbit, Entity::from_raw(1), press);
                    captured = ctx.is_using_pointer();
                },
            );
            (orbit.yaw, orbit.zoom, captured)
        };
        let scroll = || egui::Event::Scroll(egui::vec2(0.0, 120.0));
        let (_, zoom, _) = frame(
            false,
            None,
            vec![egui::Event::PointerMoved(inside), scroll()],
        );
        assert_eq!(zoom, 1.0, "an overlapping panel owns the wheel");
        let (_, zoom, _) = frame(true, None, vec![scroll()]);
        assert!(zoom < 1.0);

        let (yaw, _, captured) = frame(true, Some(inside), vec![button(inside, true)]);
        assert!(captured);
        let (turned, unchanged_zoom, captured) = frame(
            false,
            None,
            vec![egui::Event::PointerMoved(outside), scroll()],
        );
        assert_ne!(yaw, turned);
        assert_eq!(zoom, unchanged_zoom);
        assert!(
            captured,
            "the world cannot start another gesture during the drag"
        );
        frame(false, None, vec![button(outside, false)]);

        frame(false, Some(outside), vec![button(outside, true)]);
        frame(false, None, vec![button(outside, false)]);
        frame(
            true,
            Some(inside),
            vec![egui::Event::PointerMoved(inside), button(inside, true)],
        );
        let (_, unchanged_zoom, _) = frame(true, None, vec![button(inside, false)]);
        assert_eq!(
            zoom, unchanged_zoom,
            "the outside click is not part of a double-click"
        );
        frame(true, Some(inside), vec![button(inside, true)]);
        let (yaw, zoom, _) = frame(true, None, vec![button(inside, false)]);
        assert_eq!(yaw, Orbit::default().yaw);
        assert_eq!(zoom, 1.0);
    }

    #[test]
    fn equipment_actions_only_accept_document_controls() {
        let document = include_str!("../../rmlui/documents/character_preview.rml");
        for (slot, label, key) in SLOTS {
            let remove = format!("{REMOVE}{key}");
            assert!(document.contains(&format!("id=\"{remove}\"")));
            assert!(document.contains(&format!("character-preview-label\">{label}</div>")));
            assert_eq!(Action::from_id(&remove), Some(Action::TakeOff(slot)));
        }
        assert_eq!(Action::from_id("character-preview-remove-0"), None);
        assert_eq!(Action::from_id(VIEW), None);
    }
}
