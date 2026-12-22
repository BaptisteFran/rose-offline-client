use std::sync::Arc;

use rose_data::{EquipmentIndex, StackableItem, StringDatabase};
use rose_data_json::{
    full_catalog_to_item_database, full_catalog_to_product_database, FullItemGrade,
};
use rose_file_readers::{StlFile, StlType};
use rose_network_irose::game_client_packets::PacketClientCraftItem;

use super::*;

const TARGET: ItemSlot = ItemSlot::Inventory(InventoryPageType::Equipment, 0);
const CHEMICAL: ItemSlot = ItemSlot::Inventory(InventoryPageType::Materials, 1);
const ORE: ItemSlot = ItemSlot::Inventory(InventoryPageType::Materials, 2);
const SKILL: Refiner = Refiner::Skill(SkillSlot(1, 2));
const NPC: Refiner = Refiner::Npc(ClientEntityId(0x321));

fn fixture_items() -> ItemDatabase {
    let empty = || StlFile::from_entries(StlType::Normal, Vec::new(), 1);
    let strings = StringDatabase {
        language: 0,
        encode_ability_type: |_| None,
        encode_clan_member_position: |_| None,
        encode_item_class: |_| None,
        encode_skill_target_filter: |_| None,
        encode_skill_type: |_| None,
        ability: empty(),
        clan: empty(),
        client_strings: empty(),
        item: enum_map::EnumMap::from_fn(|_| empty()),
        item_prefix: empty(),
        item_class: empty(),
        job: empty(),
        job_class: empty(),
        npc: empty(),
        npc_store_tabs: empty(),
        planet: empty(),
        quest: empty(),
        skill: empty(),
        skill_target: empty(),
        skill_type: empty(),
        status_effect: empty(),
        union: empty(),
        zone: empty(),
    };
    let mut catalog: rose_data_json::FullItemCatalog = serde_json::from_str(r#"{
        "format_version": 1,
        "items": [
          {"type":"weapon", "id":{"item_type":"Weapon", "item_number":1}, "name":"Sword", "class":"one_handed_sword", "quality":30},
          {"type":"body", "id":{"item_type":"Body", "item_number":1}, "name":"Armour", "class":"combat_uniform", "quality":35},
          {"type":"material", "id":{"item_type":"Material", "item_number":60}, "name":"Catalyst", "class":"chemicals", "quality":80},
          {"type":"material", "id":{"item_type":"Material", "item_number":61}, "name":"Ore", "class":"refining_material"},
          {"type":"material", "id":{"item_type":"Material", "item_number":80}, "name":"Other catalyst", "class":"chemicals", "quality":120}
        ]
    }"#).unwrap();
    catalog.item_grades = vec![
        FullItemGrade {
            attack: 0,
            hit: 0,
            defence: 0,
            resistance: 0,
            avoid: 0,
            glow_colour: (0.0, 0.0, 0.0)
        };
        10
    ];
    full_catalog_to_item_database(catalog, Arc::new(strings))
}

fn equipment(number: usize, grade: u8, durability: u8) -> Item {
    let mut equipment = EquipmentItem::new(ItemReference::weapon(number), durability).unwrap();
    equipment.grade = grade;
    equipment.into()
}

fn material(number: usize, quantity: u32) -> Item {
    StackableItem::new(ItemReference::material(number), quantity)
        .unwrap()
        .into()
}

struct Fixture {
    inventory: Inventory,
    items: ItemDatabase,
    products: ProductDatabase,
    target: Staged,
    materials: Materials,
}

impl Fixture {
    fn new() -> Self {
        let target = Staged::new(TARGET, &equipment(1, 0, 60));
        let catalyst = Staged::new(CHEMICAL, &material(60, 10));
        let ore = Staged::new(ORE, &material(61, 8));
        let mut inventory = Inventory::default();
        inventory.equipment.slots[0] = Some(target.item.clone());
        inventory.materials.slots[1] = Some(catalyst.item.clone());
        inventory.materials.slots[2] = Some(ore.item.clone());
        let catalog = serde_json::from_str(include_str!(
            "../../../../rose-offline/rose-data-json/content/products.json"
        ))
        .unwrap();
        Self {
            inventory,
            items: fixture_items(),
            products: full_catalog_to_product_database(catalog),
            target,
            materials: [Some(catalyst), Some(ore), None],
        }
    }

    fn prepare(&self, refiner: Refiner, mp: i32) -> Result<ClientMessage, InvalidAttempt> {
        prepare_attempt(
            refiner,
            &self.inventory,
            mp,
            &self.items,
            &self.products,
            &self.target,
            &self.materials,
        )
    }
}

#[test]
fn reads_the_grade_rows_and_only_the_required_materials() {
    let fixture = Fixture::new();
    let sword = fixture.target.item.as_equipment().unwrap();
    let body = EquipmentItem::new(ItemReference::new(ItemType::Body, 1), 60).unwrap();
    let (quality, weapon) = recipe(&fixture.items, &fixture.products, sword).unwrap();
    let (_, armour) = recipe(&fixture.items, &fixture.products, &body).unwrap();
    assert_eq!(quality, 30);
    assert_eq!(weapon.len(), 2);
    assert_eq!(
        weapon[0],
        Requirement {
            material: Material::Class(ItemClass::Chemicals),
            quantity: 5
        }
    );
    assert_eq!(
        weapon[1],
        Requirement {
            material: Material::Exact(ItemReference::material(61)),
            quantity: 7
        }
    );
    assert_eq!(armour[1].quantity, 5);
    let third_slot = equipment(1, 2, 60);
    assert_eq!(
        recipe(
            &fixture.items,
            &fixture.products,
            third_slot.as_equipment().unwrap()
        )
        .unwrap()
        .1
        .len(),
        3
    );
    let capped = equipment(1, MAX_GRADE, 60);
    assert!(recipe(
        &fixture.items,
        &fixture.products,
        capped.as_equipment().unwrap()
    )
    .is_none());
}

#[test]
fn prepares_skill_and_npc_wire_requests_without_changing_inventory() {
    let fixture = Fixture::new();
    let skill = match fixture.prepare(SKILL, 180).unwrap() {
        ClientMessage::CraftSkillUpgradeItem {
            skill_slot,
            item_slot,
            ingredients,
        } => PacketClientCraftItem::SkillUpgradeItem {
            skill_slot,
            item_slot,
            ingredients,
        },
        other => panic!("wrong skill request: {other:?}"),
    };
    let npc = match fixture.prepare(NPC, 0).unwrap() {
        ClientMessage::CraftNpcUpgradeItem {
            npc_entity_id,
            item_slot,
            ingredients,
        } => PacketClientCraftItem::NpcUpgradeItem {
            npc_entity_id,
            item_slot,
            ingredients,
        },
        other => panic!("wrong NPC request: {other:?}"),
    };
    let packet = Packet::from(&skill);
    assert_eq!(packet.command, 0x7bc);
    assert_eq!(&packet.data[..], &[4, 32, 12, 73, 74, 0]);
    let packet = Packet::from(&npc);
    assert_eq!(packet.command, 0x7bc);
    assert_eq!(&packet.data[..], &[5, 0x21, 0x03, 12, 73, 74, 0]);
    assert_eq!(
        fixture.inventory.get_item(TARGET),
        Some(&fixture.target.item)
    );
    assert_eq!(
        fixture.inventory.get_item(CHEMICAL).unwrap().get_quantity(),
        10
    );
    assert_eq!(
        fixture.prepare(SKILL, 179).err(),
        Some(InvalidAttempt::Cost)
    );
}

#[test]
fn refuses_invalid_slots_and_materials_before_building_a_request() {
    let mut fixture = Fixture::new();
    for invalid in [
        ItemSlot::Equipment(EquipmentIndex::Weapon),
        ItemSlot::Inventory(InventoryPageType::Equipment, INVENTORY_PAGE_SIZE),
        ItemSlot::Inventory(InventoryPageType::ItemMall, 0),
        CHEMICAL,
    ] {
        fixture.target.slot = invalid;
        assert_eq!(
            fixture.prepare(SKILL, 500).err(),
            Some(InvalidAttempt::Target)
        );
    }
    fixture.target.slot = TARGET;
    for invalid in [
        TARGET,
        ItemSlot::Inventory(InventoryPageType::Materials, INVENTORY_PAGE_SIZE),
        ItemSlot::Inventory(InventoryPageType::ItemMall, 1),
        ItemSlot::Equipment(EquipmentIndex::Weapon),
    ] {
        fixture.materials[0].as_mut().unwrap().slot = invalid;
        assert_eq!(
            fixture.prepare(SKILL, 500).err(),
            Some(InvalidAttempt::Materials)
        );
    }
    fixture.materials[0].as_mut().unwrap().slot = CHEMICAL;
    let correct = fixture.materials.clone();
    for wrong in [
        [correct[0].clone(), correct[0].clone(), None],
        [correct[0].clone(), None, None],
        [correct[0].clone(), correct[1].clone(), correct[1].clone()],
        [correct[1].clone(), correct[0].clone(), None],
    ] {
        fixture.materials = wrong;
        assert_eq!(
            fixture.prepare(SKILL, 500).err(),
            Some(InvalidAttempt::Materials)
        );
    }
    fixture.materials = correct;
    for invalid in [
        Refiner::Skill(SkillSlot(0, SKILL_PAGE_SIZE)),
        Refiner::Skill(SkillSlot(usize::MAX, 0)),
        Refiner::Npc(ClientEntityId(0)),
        Refiner::Npc(ClientEntityId(usize::from(u16::MAX))),
    ] {
        assert_eq!(
            fixture.prepare(invalid, 500).err(),
            Some(InvalidAttempt::Source)
        );
    }
    let short = material(61, 6);
    *fixture.inventory.get_item_slot_mut(ORE).unwrap() = Some(short.clone());
    fixture.materials[1] = Some(Staged::new(ORE, &short));
    assert_eq!(
        fixture.prepare(SKILL, 500).err(),
        Some(InvalidAttempt::Materials)
    );
}

#[test]
fn refuses_stale_targets_and_stacks_even_if_the_replacement_looks_usable() {
    let mut fixture = Fixture::new();
    for replacement in [
        None,
        Some(equipment(1, 1, 60)),
        Some(equipment(1, 0, 55)),
        Some(equipment(2, 0, 60)),
    ] {
        *fixture.inventory.get_item_slot_mut(TARGET).unwrap() = replacement;
        assert_eq!(
            fixture.prepare(SKILL, 500).err(),
            Some(InvalidAttempt::StaleTarget)
        );
    }
    *fixture.inventory.get_item_slot_mut(TARGET).unwrap() = Some(fixture.target.item.clone());
    for replacement in [None, Some(material(60, 9)), Some(material(80, 10))] {
        *fixture.inventory.get_item_slot_mut(CHEMICAL).unwrap() = replacement;
        assert_eq!(
            fixture.prepare(SKILL, 500).err(),
            Some(InvalidAttempt::StaleMaterial)
        );
    }
    // An explicitly reselected stack of a different catalyst in the same class is fine.
    let replacement = fixture.inventory.get_item(CHEMICAL).unwrap();
    fixture.materials[0] = Some(Staged::new(CHEMICAL, replacement));
    assert!(fixture.prepare(SKILL, 500).is_ok());
}

#[test]
fn costs_match_the_server_and_the_display_matches_rosebrowser() {
    assert_eq!(SKILL.cost(1, 37), Cost::Mana(256));
    assert_eq!(NPC.cost(1, 37), Cost::Zuly(843));
    assert!(!NPC.cost(1, 37).can_pay(10_000, Money(842)));
    assert_eq!(NPC.cost(0, 37), Cost::Zuly(0));
    assert_eq!(displayed_percent(8, 30, 60, 80, 100), 41);
    assert_eq!(displayed_percent(8, 30, 60, 80, 120), 59);
    assert_eq!(displayed_percent(8, 30, 60, 0, 100), 1);
    assert_eq!(displayed_percent(0, 30, 60, 80, 100), 99);
}

#[test]
fn decodes_and_displays_only_the_server_outcome_for_the_pending_target() {
    let target = Staged::new(TARGET, &equipment(1, 5, 60));
    for (success, grade, durability, money) in
        [(true, 6, 62, None), (false, 3, 54, Some(Money(450_000)))]
    {
        let mut pending = Some(PendingAttempt::new(&target, Instant::now()));
        assert!(PendingAttempt::receive(
            &mut pending,
            &ServerMessage::CraftSuccessRateReply {
                success_rate: Some(98)
            }
        )
        .is_none());
        assert!(PendingAttempt::receive(
            &mut pending,
            &ServerMessage::CraftUpgradeItem {
                success,
                update_items: vec![(TARGET, Some(equipment(2, grade, durability)))],
                money,
            }
        )
        .is_none());
        assert!(pending.is_some());
        let items = vec![
            (CHEMICAL, None),
            (ORE, Some(material(61, 1))),
            (TARGET, Some(equipment(1, grade, durability))),
        ];
        let packet = Packet::from(&PacketServerCraftItem::UpgradeSuccess {
            success,
            items: items.clone(),
            money,
        });
        assert_eq!(packet.command, 0x7bc);
        assert_eq!(packet.data[0], 8);
        let reply = decode_server(&packet).unwrap().unwrap();
        assert!(is_message(&reply));
        assert!(
            matches!(&reply, ServerMessage::CraftUpgradeItem { success: ok, update_items, money: balance } if *ok == success && *balance == money && update_items == &items)
        );
        assert_eq!(
            PendingAttempt::receive(&mut pending, &reply),
            Some(Outcome::Rolled {
                success,
                grade,
                durability
            })
        );
        assert!(pending.is_none());
        assert!(PendingAttempt::receive(&mut pending, &reply).is_none());
    }
    let refusal = Packet::from(&PacketServerCraftItem::UpgradeFailed {
        error: CraftMakeError::NpcTooFarAway,
    });
    assert_eq!(refusal.data[0], 9);
    let reply = decode_server(&refusal).unwrap().unwrap();
    assert!(is_message(&reply));
    let mut pending = Some(PendingAttempt::new(&target, Instant::now()));
    assert_eq!(
        PendingAttempt::receive(&mut pending, &reply),
        Some(Outcome::Rejected("The refining NPC is too far away."))
    );
    assert!(pending.is_none());
}

#[test]
fn finishes_refinement_when_the_server_drops_the_target() {
    let target = Staged::new(TARGET, &equipment(1, 5, 60));
    for success in [true, false] {
        let mut pending = Some(PendingAttempt::new(&target, Instant::now()));
        assert!(PendingAttempt::receive(
            &mut pending,
            &ServerMessage::CraftUpgradeItem {
                success,
                update_items: vec![(CHEMICAL, None)],
                money: None,
            },
        )
        .is_none());
        assert!(pending.is_some());

        let packet = Packet::from(&PacketServerCraftItem::UpgradeSuccess {
            success,
            items: vec![(CHEMICAL, None), (TARGET, None)],
            money: None,
        });
        let reply = decode_server(&packet).unwrap().unwrap();
        let outcome = PendingAttempt::receive(&mut pending, &reply).unwrap();
        assert_eq!(outcome, Outcome::Dropped { success });
        assert!(outcome.text().contains("only you can pick it up"));
        assert!(pending.is_none());
    }
}

#[test]
fn leaves_artisan_rate_replies_and_other_craft_frames_alone() {
    let packet = |command, data: &[u8]| Packet {
        command,
        data: data.to_vec().into(),
    };
    for craft in 1..=7 {
        assert!(decode_server(&packet(0x7bc, &[craft])).unwrap().is_none());
    }
    assert!(decode_server(&packet(0x706, &[80])).unwrap().is_none());
    assert!(!is_message(&ServerMessage::CraftSuccessRateReply {
        success_rate: Some(80)
    }));
    assert!(decode_server(&packet(0x7bc, &[8, 0, 1])).is_err());
    assert!(decode_server(&packet(0x7bc, &[9])).is_err());
}
