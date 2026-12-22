use bevy::prelude::{Entity, Vec2};
use bevy_egui::egui::{self, Pos2, Rect, TouchPhase};

use crate::rmlui::RmlUiPort;

fn stick_id() -> egui::Id {
    egui::Id::new("rose_touch_move_stick")
}

pub(super) fn stick_rect(
    ctx: &egui::Context,
    screen: Rect,
    rml: Option<&RmlUiPort>,
) -> Option<Rect> {
    const GAP: f32 = 12.0;
    let short_side = screen.width().min(screen.height());
    let size = (short_side * 0.13)
        .clamp(48.0, 70.0)
        .min(short_side - 2.0 * GAP);
    if !screen.is_finite() || size < 24.0 {
        return None;
    }

    let covers = rml.map(|ui| {
        [
            ui.chat.rect("chat-window"),
            ui.quickbars.rect("quickbar"),
            ui.quickbars.rect("quickbar2"),
            ui.hud.rect("hud-player"),
            ui.hud.rect("hud-quest-tracker"),
            ui.inventory.rect("inventory-window"),
            ui.menu.rect("hud-menu-toggle"),
        ]
    });
    // Prefer the lower left, but keep the native desktop chat and bars usable.
    let bottom = screen.bottom() - GAP;
    for left in [screen.left() + GAP, screen.right() - GAP - size] {
        let mut y = bottom - size;
        while y >= screen.top() + GAP {
            let rect = Rect::from_min_size(egui::pos2(left, y), egui::Vec2::splat(size));
            let over_rml = covers
                .iter()
                .flatten()
                .flatten()
                .any(|r| r.intersects(rect));
            let over_egui = [
                rect.center(),
                rect.left_top(),
                rect.right_top(),
                rect.left_bottom(),
                rect.right_bottom(),
            ]
            .into_iter()
            .any(|pos| {
                ctx.layer_id_at(pos).is_some_and(|layer| {
                    layer != egui::LayerId::background() && layer.id != stick_id()
                })
            });
            if !over_rml && !over_egui {
                return Some(rect);
            }
            y -= size + GAP;
        }
    }
    None
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Pointer {
    Mouse,
    Touch(egui::TouchId),
}

#[derive(Default)]
pub(super) struct TouchStick {
    player: Option<Entity>,
    rect: Option<Rect>,
    captured: Vec<Pointer>,
    aim: Option<(Pointer, Pos2)>,
    pointer_blocked: bool,
}

impl TouchStick {
    pub(super) fn set_player(&mut self, player: Option<Entity>) {
        if self.player != player {
            self.reset_gesture();
            self.player = player;
        }
    }

    pub(super) fn reset_gesture(&mut self) {
        self.hide();
        self.captured.clear();
    }

    pub(super) fn held_rect(&self, screen: Rect) -> Option<Rect> {
        self.rect
            .filter(|rect| self.aim.is_some() && screen.contains_rect(*rect))
    }

    pub(super) fn hide(&mut self) {
        // Stop movement, but consume the rest of any gesture that started here.
        self.rect = None;
        self.aim = None;
    }

    pub(super) fn blocks_pointer(&self) -> bool {
        self.pointer_blocked
    }

    pub(super) fn contains(&self, pos: Pos2) -> bool {
        self.rect.is_some_and(|rect| rect.contains(pos))
    }

    fn handle(&mut self, pointer: Pointer, phase: TouchPhase, pos: Pos2) -> bool {
        if phase == TouchPhase::Start && self.contains(pos) && !self.captured.contains(&pointer) {
            if self.captured.is_empty() {
                self.aim = Some((pointer, pos));
            }
            self.captured.push(pointer);
        }
        if !self.captured.contains(&pointer) {
            return false;
        }
        self.pointer_blocked = true;
        if matches!(phase, TouchPhase::End | TouchPhase::Cancel) {
            self.release(pointer);
        } else if let Some((owner, point)) = &mut self.aim {
            if *owner == pointer {
                *point = pos;
            }
        }
        true
    }

    fn release(&mut self, pointer: Pointer) {
        self.captured.retain(|&captured| captured != pointer);
        if self.aim.is_some_and(|(owner, _)| owner == pointer) {
            self.aim = None;
        }
    }

    pub(super) fn filter_input(
        &mut self,
        input: &mut egui::RawInput,
        rect: Option<Rect>,
        mouse_down: bool,
    ) {
        self.pointer_blocked = !self.captured.is_empty();
        if rect != self.rect {
            self.aim = None;
        }
        self.rect = rect;
        if self.rect.is_none() && self.captured.is_empty() {
            return;
        }

        let mut suppress_touch_pointer = None;
        input.events.retain(|event| match *event {
            egui::Event::Touch { id, phase, pos, .. } => {
                let captured = self.handle(Pointer::Touch(id), phase, pos);
                suppress_touch_pointer = Some(captured);
                !captured
            }
            // bevy_egui queues the real mouse events first, then each Touch
            // followed by its optional emulated mouse events. Filter that
            // entire group so the release can't activate something underneath.
            egui::Event::PointerMoved(_)
            | egui::Event::PointerButton { .. }
            | egui::Event::PointerGone
                if suppress_touch_pointer.is_some() =>
            {
                !suppress_touch_pointer.unwrap_or(false)
            }
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                ..
            } => {
                let phase = if pressed {
                    TouchPhase::Start
                } else {
                    TouchPhase::End
                };
                !self.handle(Pointer::Mouse, phase, pos)
            }
            egui::Event::PointerMoved(pos) => !self.handle(Pointer::Mouse, TouchPhase::Move, pos),
            egui::Event::PointerGone => {
                !self.handle(Pointer::Mouse, TouchPhase::Cancel, Pos2::ZERO)
            }
            _ => true,
        });
        // A release can be missing from egui after the platform cursor leaves the window.
        if !mouse_down {
            self.release(Pointer::Mouse);
        }
    }

    fn offset(&self) -> egui::Vec2 {
        let (Some(rect), Some((_, point))) = (self.rect, self.aim) else {
            return egui::Vec2::ZERO;
        };
        let delta = (point - rect.center()) / (rect.width() * 0.31);
        if !delta.is_finite() {
            return egui::Vec2::ZERO;
        }
        delta / delta.length().max(1.0)
    }

    pub(super) fn axes(&self) -> Vec2 {
        let offset = self.offset();
        if offset.length_sq() > 0.15_f32.powi(2) {
            Vec2::new(offset.x, -offset.y)
        } else {
            Vec2::ZERO
        }
    }

    pub(super) fn draw(&self, ctx: &egui::Context) {
        let Some(rect) = self.rect else { return };
        let area = egui::Area::new(stick_id())
            .fixed_pos(rect.min)
            .constrain(false)
            .enabled(false) // Pointer capture is handled before egui sees the gesture.
            .show(ctx, |ui| ui.set_min_size(rect.size()));
        let painter = ctx.layer_painter(area.response.layer_id);
        let center = rect.center();
        let radius = rect.width() * 0.5;
        let stroke = egui::Stroke::new(1.5_f32, egui::Color32::from_white_alpha(160));
        painter.circle(center, radius, egui::Color32::from_black_alpha(115), stroke);
        painter.circle(
            center + self.offset() * radius * 0.62,
            radius * 0.37,
            egui::Color32::from_white_alpha(150),
            stroke,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn primary(pos: Pos2, pressed: bool) -> egui::Event {
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        }
    }

    fn finger(id: u64, pos: Pos2, phase: TouchPhase) -> egui::Event {
        egui::Event::Touch {
            device_id: egui::TouchDeviceId(0),
            id: egui::TouchId(id),
            pos,
            phase,
            force: 0.0,
        }
    }

    #[test]
    fn touch_stick_owns_its_finger_and_the_emulated_pointer_through_release() {
        let mut stick = TouchStick::default();
        let center = egui::pos2(45.0, 220.0);
        let outside = center + egui::vec2(0.0, -180.0);
        let placement = Some(Rect::from_center_size(center, egui::Vec2::splat(60.0)));
        let start = center + egui::vec2(0.0, -1.0);
        let frame = |stick: &mut TouchStick, events, placement| {
            let mut input = egui::RawInput {
                events,
                ..Default::default()
            };
            stick.filter_input(&mut input, placement, false);
            std::mem::take(&mut input.events)
        };
        assert!(frame(
            &mut stick,
            vec![
                finger(7, start, TouchPhase::Start),
                egui::Event::PointerMoved(start),
                primary(start, true)
            ],
            placement
        )
        .is_empty());
        assert!(stick.blocks_pointer());
        assert_eq!(stick.axes(), Vec2::ZERO); // Near the center, inside the dead zone.

        let events = frame(
            &mut stick,
            vec![
                finger(8, outside, TouchPhase::Start),
                finger(7, outside, TouchPhase::Move),
                egui::Event::PointerMoved(outside),
            ],
            placement,
        );
        assert!(matches!(
            events.as_slice(),
            [egui::Event::Touch {
                id: egui::TouchId(8),
                ..
            }]
        ));
        assert_eq!(stick.axes(), Vec2::Y);

        assert!(frame(
            &mut stick,
            vec![
                finger(7, outside, TouchPhase::End),
                primary(outside, false),
                egui::Event::PointerGone
            ],
            None
        )
        .is_empty());
        assert_eq!(stick.axes(), Vec2::ZERO);
        assert!(stick.blocks_pointer()); // The release frame is still owned by the stick.
        assert_eq!(
            frame(&mut stick, vec![primary(outside, true)], None).len(),
            1
        );
        assert!(!stick.blocks_pointer());
    }

    #[test]
    fn mouse_stick_stops_on_disable_and_requires_a_new_press() {
        let mut stick = TouchStick::default();
        let center = egui::pos2(45.0, 220.0);
        let right = center + egui::vec2(150.0, 0.0);
        let placement = Some(Rect::from_center_size(center, egui::Vec2::splat(60.0)));
        let frame = |stick: &mut TouchStick, events, placement, down| {
            let mut input = egui::RawInput {
                events,
                ..Default::default()
            };
            stick.filter_input(&mut input, placement, down);
            input.events
        };
        assert!(frame(
            &mut stick,
            vec![primary(center, true), egui::Event::PointerMoved(right)],
            placement,
            true
        )
        .is_empty());
        assert_eq!(stick.axes(), Vec2::X);
        assert!(frame(&mut stick, vec![], None, true).is_empty());
        assert_eq!(stick.axes(), Vec2::ZERO);
        assert!(frame(
            &mut stick,
            vec![egui::Event::PointerMoved(right)],
            placement,
            true
        )
        .is_empty());
        assert_eq!(stick.axes(), Vec2::ZERO);
        assert!(frame(&mut stick, vec![primary(right, false)], placement, false).is_empty());
        assert_eq!(
            frame(&mut stick, vec![primary(right, true)], placement, true).len(),
            1
        );
        assert!(!stick.blocks_pointer());
    }
}
