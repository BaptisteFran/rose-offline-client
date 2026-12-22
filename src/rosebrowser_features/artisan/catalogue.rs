use std::collections::{BTreeMap, HashMap, HashSet};

use rose_data::{
    ItemClass, ItemDatabase, ItemReference, ItemType, ProductDatabase, SkillData, SkillId,
    PRODUCT_MAKE_SLOTS,
};

use super::{recipe_for, requirements, valid_make};

#[derive(Default)]
pub(super) struct Catalogue {
    pub(super) groups: Vec<Group>,
    pub(super) has_locked_recipes: bool,
}

pub(super) struct Group {
    pub(super) label: String,
    pub(super) skill: SkillId,
    pub(super) items: Vec<ItemReference>,
}

const ITEM_TABLES: [(ItemType, &str); 14] = [
    (ItemType::Face, "Face Accessory"),
    (ItemType::Head, "Headgear"),
    (ItemType::Body, "Chest"),
    (ItemType::Hands, "Gloves"),
    (ItemType::Feet, "Footwear"),
    (ItemType::Back, "Back Equipment"),
    (ItemType::Jewellery, "Jewellery"),
    (ItemType::Weapon, "Weapon"),
    (ItemType::SubWeapon, "Sub Weapon"),
    (ItemType::Consumable, "Consumable"),
    (ItemType::Gem, "Gem"),
    (ItemType::Material, "Material"),
    (ItemType::Quest, "Quest Item"),
    (ItemType::Vehicle, "Vehicle Part"),
];

type Target = (ItemType, Option<ItemClass>, &'static str);

// Keep craftcatalogue.js's target order; native eligibility still uses the
// exact make number (SKILL.POWER), so Castle Gear is separate from Cart Craft.
fn targets(power: u32) -> &'static [Target] {
    use ItemClass as C;
    use ItemType as T;

    match power {
        11 => &[(T::Weapon, None, "Sword")],
        12 => &[(T::Weapon, None, "Blunt Weapon")],
        13 => &[(T::Weapon, None, "Bow")],
        14 => &[(T::Weapon, None, "Gun")],
        15 => &[
            (T::Weapon, None, "Magic Weapon"),
            (T::SubWeapon, None, "Magic Tool"),
        ],
        16 => &[
            (T::SubWeapon, None, "Shield"),
            (T::Back, Some(C::BackArmor), "Backshield"),
            (T::Back, Some(C::Bag), "Backpack"),
            (T::Back, Some(C::Wings), "Wings"),
        ],
        17 => &[
            (T::Head, None, "Helmet"),
            (T::Body, None, "Chest"),
            (T::Hands, None, "Gloves"),
            (T::Feet, None, "Boots"),
        ],
        18 => &[
            (T::Head, None, "Hat"),
            (T::Body, None, "Chest"),
            (T::Hands, None, "Gloves"),
            (T::Feet, None, "Shoes"),
        ],
        19 => &[
            (T::Head, None, "Hat"),
            (T::Body, None, "Chest"),
            (T::Hands, None, "Gloves"),
            (T::Feet, None, "Shoes"),
            (T::Face, None, "Mask"),
        ],
        21 => &[
            (T::Vehicle, Some(C::CartBody), "Cart Frame"),
            (T::Vehicle, Some(C::CartEngine), "Cart Engine"),
            (T::Vehicle, Some(C::CartWheels), "Cart Wheels"),
            (T::Vehicle, Some(C::CartAccessory), "Cart Accessory"),
        ],
        22 => &[
            (T::Vehicle, Some(C::CastleGearBody), "Castle Gear Body"),
            (T::Vehicle, Some(C::CastleGearEngine), "Castle Gear Engine"),
            (T::Vehicle, Some(C::CastleGearLeg), "Castle Gear Leg"),
            (T::Vehicle, Some(C::CastleGearWeapon), "Castle Gear Weapon"),
        ],
        35 => &[(T::Gem, None, "Gem")],
        _ => &[],
    }
}

fn gem_family_label(name: &str, family: usize) -> String {
    let name = name.trim();
    let label = name
        .strip_suffix(']')
        .and_then(|name| name.rsplit_once('['))
        .filter(|(_, grade)| !grade.is_empty() && grade.bytes().all(|byte| byte.is_ascii_digit()))
        .map_or(name, |(label, _)| label.trim_end());
    if label.is_empty() {
        format!("Gem {family}")
    } else {
        label.to_owned()
    }
}

pub(super) fn build(
    items: &ItemDatabase,
    products: &ProductDatabase,
    skills: &[&SkillData],
) -> Catalogue {
    let mut catalogue = Catalogue::default();
    if skills.is_empty() {
        return catalogue;
    }

    let mut skills_by_power = HashMap::<_, Vec<_>>::new();
    for (index, &skill) in skills.iter().enumerate() {
        skills_by_power
            .entry(skill.item_make_number)
            .or_default()
            .push((index, skill));
    }

    // Scan the item tables once, then emit groups in offered skill, web target
    // (or fallback table), and gem family order. Item rows are already ordered.
    let mut groups = BTreeMap::new();
    for (table, (kind, fallback)) in ITEM_TABLES.into_iter().enumerate() {
        for item in items.iter_items(kind) {
            let Some(data) = items.get_base_item(item) else {
                continue;
            };
            let power = data.craft_skill_type;
            let Some(offered) = skills_by_power.get(&power) else {
                continue;
            };
            let targets = targets(power);
            let (order, label) = targets
                .iter()
                .enumerate()
                .find_map(|(index, &(table, class, label))| {
                    (table == kind && class.is_none_or(|class| class == data.class))
                        .then_some((index, label))
                })
                .unwrap_or((targets.len() + table, fallback));
            let family =
                (power == 35 && kind == ItemType::Gem).then_some(item.item_number / 10 * 10);

            for &(index, skill) in offered {
                if data.craft_skill_level > skill.level {
                    // A locked row must pass the same checks apart from skill level.
                    if !catalogue.has_locked_recipes {
                        catalogue.has_locked_recipes =
                            valid_make(item, &[None; PRODUCT_MAKE_SLOTS])
                                && products
                                    .get_product(data.craft_material as usize)
                                    .and_then(requirements)
                                    .is_some();
                    }
                } else if recipe_for(items, products, skill, item)
                    .and_then(requirements)
                    .is_some()
                {
                    groups
                        .entry((index, order, family))
                        .or_insert_with(|| Group {
                            label: family.map_or_else(
                                || label.to_owned(),
                                |family| gem_family_label(&data.name, family),
                            ),
                            skill: skill.id,
                            items: Vec::new(),
                        })
                        .items
                        .push(item);
                }
            }
        }
    }

    // The browser's vendor merge keeps the first nonempty group for each key.
    let mut seen = HashSet::new();
    for ((index, order, family), group) in groups {
        if seen.insert((skills[index].item_make_number, order, family)) {
            catalogue.groups.push(group);
        }
    }
    catalogue
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gem_labels_strip_only_a_trailing_grade() {
        assert_eq!(
            gem_family_label("  Œil de tigre [3]  ", 340),
            "Œil de tigre"
        );
        assert_eq!(gem_family_label("Ruby [red]", 310), "Ruby [red]");
        assert_eq!(gem_family_label("[2]", 310), "Gem 310");
    }

    #[test]
    fn cart_and_castle_gear_use_different_targets() {
        assert_eq!(
            targets(21)[0],
            (ItemType::Vehicle, Some(ItemClass::CartBody), "Cart Frame")
        );
        assert_eq!(
            targets(22)[0],
            (
                ItemType::Vehicle,
                Some(ItemClass::CastleGearBody),
                "Castle Gear Body"
            )
        );
        assert_eq!(targets(21).len(), 4);
        assert_eq!(targets(22).len(), 4);
    }
}
