use rose_data::{Item, ItemClass, ItemDatabase, ItemReference, ProductDatabase};
use rose_data_irose::encode_item_class;

pub(super) struct Preview {
    pub(super) gem: bool,
    pub(super) cost: u32,
    pub(super) materials: Vec<(ItemReference, u32)>,
}

pub(super) fn preview(
    items: &ItemDatabase,
    products: Option<&ProductDatabase>,
    item: &Item,
    at_npc: bool,
) -> Option<Preview> {
    // The current server only accepts equipment for breakup.
    let equipment = item.as_equipment()?;
    let data = items.get_base_item(equipment.item)?;
    let quality = data.quality;
    if equipment.has_socket && equipment.gem > 300 {
        let gem = ItemReference::gem(usize::from(equipment.gem));
        let gem_quality = items.get_base_item(gem)?.quality;
        let cost = if at_npc {
            quality.saturating_mul(5).saturating_add(50)
        } else {
            (quality / 2).saturating_add(gem_quality)
        };
        return Some(Preview {
            gem: true,
            cost,
            materials: vec![(gem, 1)],
        });
    }

    let product = products?.get_product(data.craft_material as usize)?;
    let materials = product
        .raw_material
        .and_then(|(class, quantity)| Some((raw_material_item(class, quality)?, quantity)))
        .into_iter()
        .chain(product.ingredients.iter().copied())
        .map(|(material, quantity)| {
            (
                material,
                estimate_quantity(quantity, equipment.durability, equipment.life),
            )
        })
        .collect();
    let cost = if at_npc {
        quality.saturating_mul(10).saturating_add(20)
    } else {
        quality.saturating_add(30)
    };
    Some(Preview {
        gem: false,
        cost,
        materials,
    })
}

fn raw_material_item(class: ItemClass, quality: u32) -> Option<ItemReference> {
    const METAL_CLASS: usize = 421;
    let class_offset = encode_item_class(class)?.checked_sub(METAL_CLASS)?;
    let tier = (quality.saturating_sub(20) / 12).clamp(1, 10);
    Some(ItemReference::material(class_offset * 10 + tier as usize))
}

fn estimate_quantity(recipe_quantity: u32, durability: u8, life: u16) -> u32 {
    // CSeparate::GetQuantity: life is 1000 when pristine, not a percent.
    // This is an estimate; craft_system rolls the actual refund independently.
    let condition = u64::from(durability) / 2 + u64::from(life) / 10 + 100;
    let quantity = u64::from(recipe_quantity) * 130 * condition / 55_000;
    u32::try_from(quantity).unwrap_or(u32::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rose_data::EquipmentItem;

    #[test]
    fn refund_estimate_uses_equipment_life_units_and_truncates() {
        let equipment = EquipmentItem::new(ItemReference::weapon(1), 120).unwrap();
        assert_eq!(
            estimate_quantity(20, equipment.durability, equipment.life),
            12
        );
        assert_eq!(estimate_quantity(20, 120, 500), 9);
        assert_eq!(estimate_quantity(1, 0, 0), 0);
    }

    #[test]
    fn raw_material_class_selects_a_quality_tier() {
        assert_eq!(
            raw_material_item(ItemClass::Cloth, 80),
            Some(ItemReference::material(55))
        );
        assert_eq!(
            raw_material_item(ItemClass::Metal, 10),
            Some(ItemReference::material(1))
        );
        assert_eq!(
            raw_material_item(ItemClass::Metal, 250),
            Some(ItemReference::material(10))
        );
        assert_eq!(raw_material_item(ItemClass::Jewel, 80), None);
    }
}
