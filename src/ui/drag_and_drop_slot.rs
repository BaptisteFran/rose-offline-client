use bevy_egui::egui;

use rose_data::{
    EquipmentIndex, Item, ItemClass, ItemType, SkillCooldown, SkillId, StatusEffectType,
};
use rose_game_common::components::{InventoryPageType, ItemSlot, SkillSlot};

use crate::{
    components::{ConsumableCooldownGroup, Cooldowns},
    resources::{GameData, UiResources, UiSprite, UiSpriteSheetType},
};

#[derive(Copy, Clone, Debug)]
pub enum DragAndDropId {
    NotDraggable,
    Inventory(ItemSlot),
    // Costume slots are not addressable by the regular ItemSlot codec.
    Costume(EquipmentIndex),
    Skill(SkillSlot),
    Hotbar(usize, usize),
    NpcStore(usize, usize),
    NpcStoreBuyList(usize),
    NpcStoreSellList(usize),
    PersonalStoreSell(usize),
    PersonalStoreSetup,
    Bank(usize),
}

pub struct DragAndDropSlot<'a> {
    dnd_id: DragAndDropId,
    size: egui::Vec2,
    border_width: f32,
    sprite: Option<UiSprite>,
    socket_sprite: Option<UiSprite>,
    broken: bool,
    cooldown_percent: Option<f32>,
    quantity: Option<usize>,
    quantity_margin: f32,
    accepts: fn(&DragAndDropId) -> bool,
    native_frame: bool,
    rml_hover: Option<bool>,
    drag_enabled: bool,
    dragged_item: Option<&'a mut Option<DragAndDropId>>,
    dropped_item: Option<&'a mut Option<DragAndDropId>>,
}

impl<'a> DragAndDropSlot<'a> {
    pub fn new(
        dnd_id: DragAndDropId,
        sprite: Option<UiSprite>,
        socket_sprite: Option<UiSprite>,
        broken: bool,
        quantity: Option<usize>,
        cooldown_percent: Option<f32>,
        accepts: fn(&DragAndDropId) -> bool,
        dragged_item: &'a mut Option<DragAndDropId>,
        dropped_item: &'a mut Option<DragAndDropId>,
        size: impl Into<egui::Vec2>,
    ) -> Self {
        Self {
            dnd_id,
            size: size.into(),
            border_width: 1.0,
            sprite,
            socket_sprite,
            broken,
            cooldown_percent,
            quantity,
            quantity_margin: 2.0,
            accepts,
            dragged_item: Some(dragged_item),
            native_frame: false,
            rml_hover: None,
            drag_enabled: true,
            dropped_item: Some(dropped_item),
        }
    }

    pub fn with_item(
        dnd_id: DragAndDropId,
        item: Option<&Item>,
        cooldowns: Option<&Cooldowns>,
        game_data: &GameData,
        ui_resources: &UiResources,
        accepts: fn(&DragAndDropId) -> bool,
        dragged_item: &'a mut Option<DragAndDropId>,
        dropped_item: &'a mut Option<DragAndDropId>,
        size: impl Into<egui::Vec2>,
    ) -> Self {
        let visual = Self::item_visual(item, cooldowns, game_data, ui_resources);
        Self::new(
            dnd_id,
            visual.sprite,
            visual.socket,
            visual.broken,
            visual.quantity,
            visual.cooldown,
            accepts,
            dragged_item,
            dropped_item,
            size,
        )
    }

    pub(crate) fn item_visual(
        item: Option<&Item>,
        cooldowns: Option<&Cooldowns>,
        game_data: &GameData,
        ui_resources: &UiResources,
    ) -> crate::rmlui::SlotVisual {
        let item_data =
            item.and_then(|item| game_data.items.get_base_item(item.get_item_reference()));
        let sprite = item_data.and_then(|item_data| {
            ui_resources.get_sprite_by_index(UiSpriteSheetType::Item, item_data.icon_index as usize)
        });
        let socket_sprite = item
            .and_then(|item| item.as_equipment())
            .and_then(|equipment_item| {
                if equipment_item.has_socket {
                    if equipment_item.gem > 300 {
                        let gem_item_data =
                            game_data.items.get_gem_item(equipment_item.gem as usize)?;
                        ui_resources.get_sprite_by_index(
                            UiSpriteSheetType::ItemSocketGem,
                            gem_item_data.gem_sprite_id as usize,
                        )
                    } else {
                        ui_resources.get_item_socket_sprite()
                    }
                } else {
                    None
                }
            });
        let broken = item
            .and_then(|item| item.as_equipment())
            .map_or(false, |item| item.life == 0);
        let quantity = match item {
            Some(Item::Stackable(stackable_item)) => Some(stackable_item.quantity as usize),
            _ => None,
        };
        let mut cooldown_percent = None;
        if let Some(cooldowns) = cooldowns {
            if let Some(item) = item.as_ref() {
                if item.get_item_type() == ItemType::Consumable {
                    if let Some(consumable_item_data) =
                        game_data.items.get_consumable_item(item.get_item_number())
                    {
                        if matches!(consumable_item_data.item_data.class, ItemClass::MagicItem) {
                            cooldown_percent = cooldowns.get_consumable_cooldown_percent(
                                ConsumableCooldownGroup::MagicItem,
                            );
                        } else if let Some(status_effect) = consumable_item_data
                            .apply_status_effect
                            .and_then(|(status_effect_id, _)| {
                                game_data.status_effects.get_status_effect(status_effect_id)
                            })
                        {
                            match status_effect.status_effect_type {
                                StatusEffectType::IncreaseHp => {
                                    cooldown_percent = cooldowns.get_consumable_cooldown_percent(
                                        ConsumableCooldownGroup::HealthRecovery,
                                    )
                                }
                                StatusEffectType::IncreaseMp => {
                                    cooldown_percent = cooldowns.get_consumable_cooldown_percent(
                                        ConsumableCooldownGroup::ManaRecovery,
                                    )
                                }
                                _ => {
                                    cooldown_percent = cooldowns.get_consumable_cooldown_percent(
                                        ConsumableCooldownGroup::Others,
                                    )
                                }
                            }
                        } else {
                            cooldown_percent = cooldowns
                                .get_consumable_cooldown_percent(ConsumableCooldownGroup::Others);
                        }
                    }
                }
            }
        }

        crate::rmlui::SlotVisual {
            sprite,
            socket: socket_sprite,
            broken,
            cooldown: cooldown_percent,
            quantity,
        }
    }

    pub fn with_skill(
        dnd_id: DragAndDropId,
        skill: Option<&SkillId>,
        cooldowns: Option<&Cooldowns>,
        game_data: &GameData,
        ui_resources: &UiResources,
        accepts: fn(&DragAndDropId) -> bool,
        dragged_item: &'a mut Option<DragAndDropId>,
        dropped_item: &'a mut Option<DragAndDropId>,
        size: impl Into<egui::Vec2>,
    ) -> Self {
        let skill_data = skill.and_then(|skill| game_data.skills.get_skill(*skill));

        let sprite = skill_data.and_then(|skill_data| {
            ui_resources
                .get_sprite_by_index(UiSpriteSheetType::Skill, skill_data.icon_number as usize)
        });

        let cooldown_percent = if let Some(cooldowns) = cooldowns {
            skill_data.and_then(|skill_data| match &skill_data.cooldown {
                SkillCooldown::Skill { .. } => cooldowns.get_skill_cooldown_percent(skill_data.id),
                SkillCooldown::Group { group, .. } => {
                    cooldowns.get_skill_group_cooldown_percent(*group)
                }
            })
        } else {
            None
        };

        Self {
            dnd_id,
            size: size.into(),
            border_width: 1.0,
            sprite,
            socket_sprite: None,
            broken: false,
            cooldown_percent,
            quantity: None,
            quantity_margin: 2.0,
            accepts,
            dragged_item: Some(dragged_item),
            native_frame: false,
            rml_hover: None,
            drag_enabled: true,
            dropped_item: Some(dropped_item),
        }
    }

    pub(crate) fn native(mut self, drag_enabled: bool) -> Self {
        self.native_frame = true;
        self.drag_enabled = drag_enabled;
        self
    }

    pub(super) fn rml_visual(&self) -> crate::rmlui::SlotVisual {
        crate::rmlui::SlotVisual {
            sprite: self.sprite.clone(),
            socket: self.socket_sprite.clone(),
            broken: self.broken,
            quantity: self.quantity,
            cooldown: self.cooldown_percent,
        }
    }

    pub(crate) fn rml_hit_only(mut self, drag_enabled: bool, hovered: bool) -> Self {
        self.native_frame = false;
        self.rml_hover = Some(hovered);
        self.drag_enabled = drag_enabled;
        self
    }

    fn can_drag(&self) -> bool {
        let can_drag_without_sprite = matches!(self.dnd_id, DragAndDropId::PersonalStoreSetup)
            || (self.rml_hover.is_some() && matches!(self.dnd_id, DragAndDropId::Skill(_)));
        self.drag_enabled
            && (self.sprite.is_some() || can_drag_without_sprite)
            && !matches!(
                self.dnd_id,
                DragAndDropId::NotDraggable
                    | DragAndDropId::Inventory(ItemSlot::Inventory(InventoryPageType::ItemMall, _))
            )
    }
}

pub(crate) fn primary_drag_released(input: &egui::InputState) -> bool {
    let pointer = &input.pointer;
    input.raw.focused
        && pointer.button_released(egui::PointerButton::Primary)
        && !pointer.primary_down()
        && !pointer.primary_clicked()
}

fn generate_cooldown_mesh(cooldown: f32, content_rect: egui::Rect) -> egui::epaint::Mesh {
    use egui::epaint::*;

    let segment_size = Vec2::new(content_rect.width() / 2.0, content_rect.height() / 2.0);
    let mut mesh = Mesh::default();

    let add_vert = |mesh: &mut Mesh, x, y| {
        let pos = mesh.vertices.len();
        mesh.vertices.push(Vertex {
            pos: Pos2::new(x, y),
            uv: WHITE_UV,
            color: Color32::from_rgba_unmultiplied(40, 40, 40, 160),
        });
        pos as u32
    };

    /*
     * 2 1+9 8
     * 3  0  7
     * 4  5  6
     */
    add_vert(
        &mut mesh,
        content_rect.min.x + segment_size.x,
        content_rect.min.y + segment_size.y,
    );
    add_vert(
        &mut mesh,
        content_rect.min.x + segment_size.x,
        content_rect.min.y,
    );
    add_vert(&mut mesh, content_rect.min.x, content_rect.min.y);
    add_vert(
        &mut mesh,
        content_rect.min.x,
        content_rect.min.y + segment_size.y,
    );
    add_vert(&mut mesh, content_rect.min.x, content_rect.max.y);
    add_vert(
        &mut mesh,
        content_rect.min.x + segment_size.x,
        content_rect.max.y,
    );
    add_vert(&mut mesh, content_rect.max.x, content_rect.max.y);
    add_vert(
        &mut mesh,
        content_rect.max.x,
        content_rect.min.y + segment_size.y,
    );
    add_vert(&mut mesh, content_rect.max.x, content_rect.min.y);
    add_vert(
        &mut mesh,
        content_rect.min.x + segment_size.x,
        content_rect.min.y,
    );

    /*
     * Triangles:
     * _______
     * |\ | /|
     * |_\|/_|
     * | /|\ |
     * |/ | \|
     * -------
     */
    const TRIANGLES_COUNT: f32 = 8.0;
    let segments = cooldown * TRIANGLES_COUNT;
    let num_segments = segments.trunc() as u32;
    for segment_id in 0..num_segments {
        mesh.add_triangle(0, segment_id + 1, segment_id + 2);
    }

    let fract_segments = segments.fract();
    if fract_segments > 0.0 {
        if let (Some(vert_1), Some(vert_2)) = (
            mesh.vertices.get(num_segments as usize + 1).map(|x| x.pos),
            mesh.vertices.get(num_segments as usize + 2).map(|x| x.pos),
        ) {
            let vertex_id = add_vert(
                &mut mesh,
                (vert_2.x - vert_1.x) * fract_segments + vert_1.x,
                (vert_2.y - vert_1.y) * fract_segments + vert_1.y,
            );
            mesh.add_triangle(0, num_segments + 1, vertex_id);
        }
    }

    mesh
}

impl<'w> DragAndDropSlot<'w> {
    pub fn draw(&self, ui: &mut egui::Ui, accepts_dragged_item: bool) -> (bool, egui::Response) {
        let sense = if self.can_drag() {
            egui::Sense::click_and_drag()
        } else {
            egui::Sense::click()
        };
        let (rect, response) = if let Some(hovered) = self.rml_hover {
            let (id, rect) = ui.allocate_space(self.size);
            let response = ui.interact_with_hovered(
                rect,
                hovered && ui.rect_contains_pointer(rect),
                id,
                sense,
            );
            (rect, response)
        } else {
            ui.allocate_exact_size(self.size, sense)
        };
        let mut dropped = false;

        if ui.is_rect_visible(rect) {
            use egui::epaint::*;

            // `Response::hovered` is false while another widget owns the drag.
            // Test the clipped rectangle and layer so a covered slot cannot take the drop.
            let is_active = self.drag_enabled
                && accepts_dragged_item
                && ui.is_enabled()
                && self.rml_hover.unwrap_or(true)
                && ui.rect_contains_pointer(rect);
            dropped = is_active && ui.input(primary_drag_released);

            let content_rect = if self.native_frame {
                ui.painter().rect(
                    rect,
                    2.0,
                    ui.visuals().extreme_bg_color,
                    crate::ui::rose_style::panel().stroke,
                );
                rect.shrink(self.border_width)
            } else {
                rect
            };
            if let Some(sprite) = self.sprite.as_ref() {
                if self.rml_hover.is_none() {
                    let mut mesh = Mesh::with_texture(sprite.texture_id);
                    mesh.add_rect_with_uv(
                        content_rect,
                        sprite.uv,
                        if !self.broken {
                            egui::Color32::WHITE
                        } else {
                            egui::Color32::LIGHT_RED
                        },
                    );
                    ui.painter().add(Shape::mesh(mesh));

                    if let Some(socket_sprite) = self.socket_sprite.as_ref() {
                        let mut mesh = Mesh::with_texture(socket_sprite.texture_id);
                        mesh.add_rect_with_uv(
                            egui::Rect::from_min_size(
                                content_rect.min,
                                egui::vec2(socket_sprite.width, socket_sprite.height),
                            ),
                            socket_sprite.uv,
                            egui::Color32::WHITE,
                        );
                        ui.painter().add(Shape::mesh(mesh));
                    }

                    if let Some(cooldown_percent) = self.cooldown_percent {
                        ui.painter().add(Shape::mesh(generate_cooldown_mesh(
                            cooldown_percent,
                            content_rect,
                        )));
                    }

                    if let Some(quantity) = self.quantity {
                        let text_galley = ui.fonts(|fonts| {
                            fonts.layout_no_wrap(
                                format!("{}", quantity),
                                FontId::monospace(12.0),
                                Color32::WHITE,
                            )
                        });

                        ui.painter().add(egui::Shape::Rect(egui::epaint::RectShape {
                            rect: Rect::from_min_max(
                                egui::Pos2::new(
                                    content_rect.max.x
                                        - text_galley.rect.right()
                                        - self.quantity_margin,
                                    content_rect.min.y,
                                ),
                                egui::Pos2::new(
                                    content_rect.max.x,
                                    content_rect.min.y
                                        + self.quantity_margin * 2.0
                                        + text_galley.rect.height(),
                                ),
                            ),
                            rounding: egui::Rounding::none(),
                            fill: Color32::from_rgba_unmultiplied(50, 50, 50, 200),
                            stroke: Stroke::NONE,
                        }));

                        ui.painter().add(Shape::galley(
                            egui::Pos2::new(
                                content_rect.max.x - text_galley.rect.right(),
                                content_rect.min.y + self.quantity_margin,
                            ),
                            text_galley,
                        ));
                    }
                }

                if self.can_drag() && response.dragged_by(egui::PointerButton::Primary) {
                    if let Some(pointer_pos) = response.interact_pointer_pos() {
                        if !response.rect.contains(pointer_pos) {
                            let tooltip_painter = ui.ctx().layer_painter(egui::LayerId::new(
                                egui::Order::Tooltip,
                                egui::Id::new("dnd_tooltip"),
                            ));
                            let mut tooltip_mesh =
                                egui::epaint::Mesh::with_texture(sprite.texture_id);
                            tooltip_mesh.add_rect_with_uv(
                                response
                                    .rect
                                    .translate(pointer_pos - response.rect.center()),
                                sprite.uv,
                                egui::Color32::WHITE,
                            );
                            tooltip_painter.add(egui::epaint::Shape::mesh(tooltip_mesh));
                        }
                    }
                }
            }

            if is_active {
                ui.painter().add(egui::Shape::Rect(egui::epaint::RectShape {
                    rect: rect.shrink(self.border_width),
                    rounding: egui::Rounding::none(),
                    fill: Default::default(),
                    stroke: egui::Stroke {
                        width: self.border_width,
                        color: egui::Color32::YELLOW,
                    },
                }));
            }
        }
        (dropped, response)
    }
}

impl DragAndDropSlot<'_> {
    pub(super) fn show_filtered(
        mut self,
        ui: &mut egui::Ui,
        accepts: impl FnOnce(&DragAndDropId) -> bool,
    ) -> egui::Response {
        let dragged_item = self.dragged_item.take().unwrap();
        let dropped_item = self.dropped_item.take().unwrap();
        let accepts_dragged_item = dragged_item.as_ref().is_some_and(|source| {
            !matches!(
                source,
                DragAndDropId::Inventory(ItemSlot::Inventory(InventoryPageType::ItemMall, _))
            ) && (self.accepts)(source)
                && accepts(source)
        });

        let (dropped, mut response) = self.draw(ui, accepts_dragged_item);
        if self.can_drag() && response.drag_started_by(egui::PointerButton::Primary) {
            dragged_item.get_or_insert(self.dnd_id);
        } else if dropped {
            *dropped_item = dragged_item.take();
            response.mark_changed();
        }
        response
    }
}

impl egui::Widget for DragAndDropSlot<'_> {
    fn ui(self, ui: &mut egui::Ui) -> egui::Response {
        self.show_filtered(ui, |_| true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rmlui::with_hit_ui;

    #[test]
    fn rml_drop_is_consumed_only_by_the_visible_slot() {
        let ctx = egui::Context::default();
        let rect = egui::Rect::from_min_size(egui::pos2(20.0, 20.0), egui::vec2(40.0, 40.0));
        let start = egui::pos2(100.0, 100.0);
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let source = DragAndDropId::Hotbar(0, 0);
        let mut dragged = Some(source);
        let mut covered_drop = None;
        let mut visible_drop = None;
        let _ = ctx.run(
            egui::RawInput {
                events: vec![egui::Event::PointerMoved(start), button(start, true)],
                ..Default::default()
            },
            |_| {},
        );
        let _ = ctx.run(
            egui::RawInput {
                events: vec![
                    egui::Event::PointerMoved(rect.center()),
                    button(rect.center(), false),
                ],
                ..Default::default()
            },
            |ctx| {
                for (name, hovered, dropped) in [
                    ("covered", false, &mut covered_drop),
                    ("visible", true, &mut visible_drop),
                ] {
                    with_hit_ui(ctx, name, rect, true, |ui| {
                        let response = ui.add(
                            DragAndDropSlot::new(
                                DragAndDropId::NotDraggable,
                                None,
                                None,
                                false,
                                None,
                                None,
                                |_| true,
                                &mut dragged,
                                dropped,
                                rect.size(),
                            )
                            .rml_hit_only(true, hovered),
                        );
                        assert_eq!(response.changed(), hovered);
                    });
                }
            },
        );
        assert!(covered_drop.is_none());
        assert!(matches!(visible_drop, Some(DragAndDropId::Hotbar(0, 0))));
        assert!(dragged.is_none(), "there must not be a second ground drop");
    }
}
