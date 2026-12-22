use bevy::prelude::{AssetServer, Assets, Handle, Image};
use bevy_egui::{egui, EguiContexts};
use rose_data::{
    Item, ItemReference, ItemType, NpcId, ZoneId, ZoneListEntry, MAX_STACKABLE_ITEM_QUANTITY,
};
use rose_data_irose::encode_item_type;
use rose_file_readers::ZonFile;

use crate::{
    model_loader::MountAppearanceCatalog,
    resources::{GameData, UiResources, UiSpriteSheetType, VfsResource},
};

use super::{
    command::{Command, EquipmentOptions, MAX_SPAWN_COUNT},
    form::{Form, Group},
};

pub(super) const ITEM_TYPES: [(ItemType, &str); 14] = [
    (ItemType::Face, "Face"),
    (ItemType::Head, "Helmet"),
    (ItemType::Body, "Armor"),
    (ItemType::Hands, "Arms"),
    (ItemType::Feet, "Boots"),
    (ItemType::Back, "Back"),
    (ItemType::Jewellery, "Jewellery"),
    (ItemType::Weapon, "Weapon"),
    (ItemType::SubWeapon, "Shield / off-hand"),
    (ItemType::Consumable, "Consumable"),
    (ItemType::Gem, "Gem"),
    (ItemType::Material, "Material"),
    (ItemType::Quest, "Quest"),
    (ItemType::Vehicle, "Ride part"),
];

fn catalog_picker<'a, T: PartialEq + Copy>(
    form: &mut impl Form,
    id: &str,
    filter_id: &'static str,
    filter: &mut String,
    selected: &mut Option<T>,
    entries: impl Iterator<Item = (T, &'a str, String)>,
) {
    form.text(filter_id, "Filter by name or ID", filter, usize::MAX);
    let query = filter.trim().to_lowercase();
    let rows: Vec<_> = entries
        .filter(|(_, name, id)| {
            query.is_empty() || id.contains(&query) || name.to_lowercase().contains(&query)
        })
        .collect();
    if let Some(index) = form.list(
        id,
        &rows,
        "No entries match.",
        |(key, _, _)| *selected == Some(*key),
        |(_, name, id)| {
            let name = if name.is_empty() { "Unnamed" } else { *name };
            (id.clone(), format!("{name} [{id}]"))
        },
    ) {
        *selected = Some(rows[index].0);
    }
}

pub(super) struct ItemForm {
    item_type: ItemType,
    mounts_only: bool,
    filter: String,
    selected: Option<ItemReference>,
    quantity: u32,
    equipment: EquipmentOptions,
}

impl Default for ItemForm {
    fn default() -> Self {
        Self {
            item_type: ItemType::Weapon,
            mounts_only: false,
            filter: String::new(),
            selected: None,
            quantity: 1,
            equipment: EquipmentOptions::default(),
        }
    }
}

impl ItemForm {
    pub(super) fn draw(
        &mut self,
        form: &mut impl Form,
        game: &GameData,
        sprites: Option<&UiResources>,
        mounts: Option<&MountAppearanceCatalog>,
    ) -> Option<Command> {
        form.group(Group::Columns, |form| {
            let previous = (self.item_type, self.mounts_only, self.selected);
            let item_type_id = form.group(Group::Catalog, |form| {
                form.choose("item-type", "Item type", &mut self.item_type, &ITEM_TYPES);
                if self.item_type == ItemType::Consumable && mounts.is_some() {
                    form.check("mounts-only", "Mounts only", &mut self.mounts_only);
                } else {
                    self.mounts_only = false;
                }
                if (self.item_type, self.mounts_only) != (previous.0, previous.1) {
                    self.selected = None;
                }
                let item_type_id = encode_item_type(self.item_type)?;
                catalog_picker(
                    form,
                    "items",
                    "item-filter",
                    &mut self.filter,
                    &mut self.selected,
                    game.items.iter_items(self.item_type).filter_map(|item| {
                        if item.item_number == 0
                            || (self.mounts_only
                                && !mounts.is_some_and(|mounts| mounts.contains(item.item_number)))
                        {
                            return None;
                        }
                        let data = game.items.get_base_item(item)?;
                        Some((
                            item,
                            data.name.as_str(),
                            format!("{item_type_id}:{}", item.item_number),
                        ))
                    }),
                );
                Some(item_type_id)
            })?;
            if self.selected != previous.2 {
                self.quantity = 1;
                self.equipment = EquipmentOptions::default();
                for id in ["item-quantity", "refine-grade", "item-condition"] {
                    form.reset_number(id);
                }
            }
            form.group(Group::Details, |form| {
                let Some((item, data)) = self
                    .selected
                    .and_then(|item| game.items.get_base_item(item).map(|data| (item, data)))
                else {
                    form.note("Select an item.");
                    return None;
                };

                if item.item_type.is_stackable_item() {
                    form.number(
                        "item-quantity",
                        "Quantity",
                        &mut self.quantity,
                        1..=MAX_STACKABLE_ITEM_QUANTITY,
                    );
                } else {
                    self.equipment_fields(form, game, item);
                }

                let sprite = sprites.and_then(|sprites| {
                    sprites.get_sprite_by_index(UiSpriteSheetType::Item, data.icon_index as usize)
                });
                let mut tooltip = Item::from_item_data(data, self.quantity);
                if let Some(Item::Equipment(item)) = &mut tooltip {
                    item.has_socket = self.equipment.socket;
                    item.gem = self.equipment.gem;
                    item.grade = self.equipment.grade;
                    item.life = self.equipment.life.unwrap_or(item.life);
                    item.is_appraised = item.gem != 0;
                    item.enforce_socket_jewellery();
                }
                form.item_preview(
                    game,
                    &format!("{} [{item_type_id}:{}]", data.name, item.item_number),
                    sprite,
                    tooltip.as_ref(),
                );

                form.group(Group::Actions, |form| {
                    let drop = if form.button("give-item", "Give to self", true) {
                        false
                    } else if form.button("drop-item", "Drop here", true) {
                        true
                    } else {
                        return None;
                    };
                    Some(Command::Item {
                        item,
                        quantity: self.quantity,
                        equipment: self.equipment,
                        drop,
                    })
                })
            })
        })
    }

    fn equipment_fields(&mut self, form: &mut impl Form, game: &GameData, item: ItemReference) {
        form.number(
            "refine-grade",
            "Refine grade",
            &mut self.equipment.grade,
            0..=9,
        );
        if item.always_has_socket() {
            form.note("This jewellery always has a socket. Only mounted gems are retained.");
        } else {
            form.check("item-socket", "Socket", &mut self.equipment.socket);
        }
        let mut gems = vec![(0, "None".into())];
        gems.extend(
            game.items
                .iter_items(ItemType::Gem)
                .filter_map(|reference| {
                    let id = u16::try_from(reference.item_number).ok()?;
                    if id == 0 || (id < 301 && item.always_has_socket()) {
                        return None;
                    }
                    let gem = game.items.get_gem_item(reference.item_number)?;
                    if gem.gem_add_ability.is_empty() {
                        return None;
                    }
                    let effects = gem
                        .gem_add_ability
                        .iter()
                        .map(|(ability, value)| format!("{ability:?} {value:+}"))
                        .collect::<Vec<_>>()
                        .join(", ");
                    Some((id, format!("{} [{id}] · {effects}", gem.item_data.name)))
                }),
        );
        form.choose(
            "item-gem",
            "Gem / appraisal option",
            &mut self.equipment.gem,
            &gems,
        );
        let mut custom_life = self.equipment.life.is_some();
        if form.check(
            "item-override-condition",
            "Override condition (drops default to random wear)",
            &mut custom_life,
        ) {
            self.equipment.life = custom_life.then_some(1000);
            form.reset_number("item-condition");
        }
        if let Some(life) = &mut self.equipment.life {
            form.number("item-condition", "Condition", life, 0..=1000);
        }
    }
}

pub(super) struct MonsterForm {
    filter: String,
    selected: Option<NpcId>,
    count: u16,
    distance: i32,
    team: Option<u32>,
}

impl Default for MonsterForm {
    fn default() -> Self {
        Self {
            filter: String::new(),
            selected: None,
            count: 1,
            distance: 250,
            team: None,
        }
    }
}

impl MonsterForm {
    pub(super) fn draw(&mut self, form: &mut impl Form, game: &GameData) -> Option<Command> {
        form.group(Group::Columns, |form| {
            form.group(Group::Catalog, |form| {
                catalog_picker(
                    form,
                    "monsters",
                    "monster-filter",
                    &mut self.filter,
                    &mut self.selected,
                    game.npcs
                        .iter()
                        .map(|npc| (npc.id, npc.name.as_str(), npc.id.get().to_string())),
                );
            });
            form.group(Group::Details, |form| {
                let Some(npc) = self.selected.and_then(|id| game.npcs.get_npc(id)) else {
                    form.note("Select a monster or NPC.");
                    return None;
                };
                form.title(&format!(
                    "{} [{}] · Level {}",
                    npc.name,
                    npc.id.get(),
                    npc.level
                ));
                form.number(
                    "monster-count",
                    "Count",
                    &mut self.count,
                    1..=MAX_SPAWN_COUNT,
                );
                form.number(
                    "monster-distance",
                    "Spawn distance",
                    &mut self.distance,
                    0..=i32::MAX,
                );
                let mut custom_team = self.team.is_some();
                if form.check(
                    "monster-override-team",
                    "Override monster team",
                    &mut custom_team,
                ) {
                    self.team = custom_team.then_some(0);
                    form.reset_number("monster-team");
                }
                if let Some(team) = &mut self.team {
                    form.number("monster-team", "Team ID", team, 0..=u32::MAX);
                }
                form.button("spawn-monster", "Spawn here", true)
                    .then_some(Command::Monster {
                        npc: npc.id,
                        count: self.count,
                        distance: self.distance,
                        team: self.team,
                    })
            })
        })
    }
}

#[derive(Default)]
pub(super) struct MapForm {
    filter: String,
    selected: Option<ZoneId>,
    preview: Option<MapPreview>,
    coords: Option<[f32; 2]>,
}

pub(super) struct MapAssets<'a> {
    pub(super) vfs: &'a VfsResource,
    pub(super) server: &'a AssetServer,
    pub(super) images: &'a Assets<Image>,
}

struct MapPreview {
    image: Handle<Image>,
    grid_origin: egui::Vec2,
    block_size: f32,
}

impl MapPreview {
    fn load(zone: &ZoneListEntry, assets: &MapAssets<'_>) -> Option<Self> {
        let path = zone.minimap_path.as_ref()?;
        let zon: ZonFile = assets.vfs.vfs.read_file(&zone.zon_file_path).ok()?;
        let block_size = 16.0 * zon.grid_per_patch * zon.grid_size;
        if !block_size.is_finite() || block_size <= 0.0 {
            return None;
        }
        // Use the same DDS loader and one-block border as the in-game minimap.
        Some(Self {
            image: assets.server.load(path.path()),
            grid_origin: egui::vec2(
                zone.minimap_start_x as f32,
                65.0 - zone.minimap_start_y as f32,
            ),
            block_size,
        })
    }

    fn world_at(&self, pixel: egui::Vec2) -> [f32; 2] {
        let grid =
            self.grid_origin + (pixel - egui::Vec2::splat(64.0)) / 64.0 * egui::vec2(1.0, -1.0);
        [
            (grid.x * self.block_size).round(),
            (grid.y * self.block_size).round(),
        ]
    }

    fn pixel_at(&self, [x, y]: [f32; 2]) -> egui::Vec2 {
        (egui::vec2(x, y) / self.block_size - self.grid_origin) * egui::vec2(64.0, -64.0)
            + egui::Vec2::splat(64.0)
    }
}

impl MapForm {
    pub(super) fn draw(
        &mut self,
        form: &mut impl Form,
        egui: &mut EguiContexts,
        game: &GameData,
        assets: Option<&MapAssets<'_>>,
    ) -> Option<Command> {
        form.group(Group::Columns, |form| {
            let previous = self.selected;
            form.group(Group::Catalog, |form| {
                catalog_picker(
                    form,
                    "maps",
                    "map-filter",
                    &mut self.filter,
                    &mut self.selected,
                    game.zone_list
                        .iter()
                        .map(|zone| (zone.id, zone.name, zone.id.get().to_string())),
                );
            });
            form.group(Group::Details, |form| {
                let Some(zone) = self.selected.and_then(|id| game.zone_list.get_zone(id)) else {
                    form.note("Select a map.");
                    return None;
                };
                if self.selected != previous {
                    self.coords = None;
                    self.preview = assets.and_then(|assets| MapPreview::load(zone, assets));
                    reset_coords(form);
                }
                form.title(&format!("{} [{}]", zone.name, zone.id.get()));
                if let Some((preview, size)) = self.preview.as_ref().and_then(|preview| {
                    let size = assets?.images.get(&preview.image)?.size();
                    (size.x > 0.0 && size.y > 0.0).then_some((preview, size))
                }) {
                    // Do not remove the registration ourselves: the HUD minimap can share it.
                    let texture = egui.add_image(preview.image.clone_weak());
                    let pixels = egui::vec2(size.x, size.y);
                    if let Some(pixel) = form.map_image(
                        texture,
                        pixels,
                        self.coords.map(|coords| preview.pixel_at(coords)),
                    ) {
                        self.coords = Some(preview.world_at(pixel));
                        reset_coords(form);
                    }
                    form.note("Click the map to fill the destination coordinates.");
                } else {
                    form.note(
                        "No map preview yet. You can use the map start or enter coordinates.",
                    );
                }
                let mut use_coords = self.coords.is_some();
                if form.check(
                    "map-use-coords",
                    "Use world coordinates instead of the map start",
                    &mut use_coords,
                ) {
                    self.coords = use_coords.then_some([0.0; 2]);
                    reset_coords(form);
                }
                if let Some(coords) = &mut self.coords {
                    form.coords(coords);
                }
                form.button("teleport-map", "Teleport to map", true)
                    .then_some(Command::move_map_from_world(zone.id, self.coords))
            })
        })
    }
}

fn reset_coords(form: &mut impl Form) {
    form.reset_number("world-x");
    form.reset_number("world-y");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn minimap_click_inverts_the_native_projection() {
        let map = MapPreview {
            image: Handle::default(),
            grid_origin: egui::vec2(32.0, 33.0),
            block_size: 16000.0,
        };
        assert_eq!(map.world_at(egui::vec2(64.0, 64.0)), [512000.0, 528000.0]);
        assert_eq!(map.world_at(egui::vec2(96.0, 128.0)), [520000.0, 512000.0]);
        assert_eq!(map.pixel_at([520000.0, 512000.0]), egui::vec2(96.0, 128.0));
    }
}
