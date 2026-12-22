use rose_data::{EquipmentItem, ItemType};

use super::*;

const SOURCE: ItemSlot = ItemSlot::Inventory(InventoryPageType::Materials, 2);
const OTHER: ItemSlot = ItemSlot::Inventory(InventoryPageType::Materials, 9);
const PRICE: Money = Money(u32::MAX as i64);

fn material(number: usize, quantity: u32) -> Item {
    StackableItem::new(ItemReference::material(number), quantity)
        .unwrap()
        .into()
}

fn sale(slot: ItemSlot) -> Sale {
    Sale {
        slot,
        item: material(1, 10),
        quantity: 6,
        price: PRICE,
    }
}

fn live(title: &str, tick: u32) -> LiveStore<'_> {
    LiveStore {
        stamp: StoreStamp(ClientEntityId(42), Tick::new(tick)),
        title,
    }
}

fn draft(title: &str, sell_items: Vec<SaleSlot>) -> ClientMessage {
    ClientMessage::PersonalStoreInstall {
        title: title.into(),
        sell_items,
    }
}

fn snapshot(slots: Vec<(u8, Item, Money)>) -> Packet {
    Packet::from(&PacketServerWishlistData { slots })
}

#[test]
fn installation_uses_the_common_wire_format_and_allows_wishlist_only() {
    let packet = encode_client(&draft("Étal", vec![(SOURCE, 6, PRICE)])).unwrap();
    assert_eq!(packet.command, 0x7c2);
    let payload = PacketClientPersonalStoreInstall::try_from(&packet).unwrap();
    assert_eq!(payload.title, "Étal");
    let (slot, wire_item, price) = &payload.sell_items[0];
    assert_eq!(
        (*slot, wire_item.get_quantity(), *price),
        (SOURCE, 6, PRICE)
    );
    let buy_only = encode_client(&draft("Wanted", vec![])).unwrap();
    assert!(PacketClientPersonalStoreInstall::try_from(&buy_only)
        .unwrap()
        .sell_items
        .is_empty());
}

#[test]
fn invalid_sales_and_prices_never_truncate_into_packets() {
    assert_eq!(unit_price("4294967295"), Some(PRICE));
    for input in ["0", "-1", "+1", "4294967296", "1.5", "1 000", ""] {
        assert_eq!(unit_price(input), None);
    }
    for rows in [
        vec![(SOURCE, 1, PRICE), (SOURCE, 2, PRICE)],
        vec![(SOURCE, 0, PRICE)],
        vec![(SOURCE, MAX_STACKABLE_ITEM_QUANTITY + 1, PRICE)],
        vec![(SOURCE, 5, Money(0))],
        vec![(SOURCE, 5, Money(PRICE.0 + 1))],
        vec![(
            ItemSlot::Inventory(InventoryPageType::ItemMall, 0),
            1,
            PRICE,
        )],
        vec![(
            ItemSlot::Inventory(InventoryPageType::Materials, INVENTORY_PAGE_SIZE),
            1,
            PRICE,
        )],
        vec![(SOURCE, 1, PRICE); STORE_SLOTS + 1],
    ] {
        assert!(encode_client(&draft("Store", rows)).is_none());
    }
    for title in ["", " ", "Bad\0title", "Two\nlines", &"é".repeat(26)] {
        assert!(encode_client(&draft(title, vec![])).is_none());
    }
    assert!(encode_client(&draft(&"é".repeat(25), vec![])).is_some());
    assert!(encode_client(&ClientMessage::PersonalStoreClose).is_none());
    assert!(encode_client(&ClientMessage::OfflineVendingStart).is_none());
}

#[test]
fn wishlist_edit_clear_and_snapshot_preserve_exact_slots_prices_and_item_numbers() {
    for order in [Some((material(6401, 999), PRICE)), None] {
        let packet = encode_client(&ClientMessage::SetWishlistItem {
            slot_index: 29,
            item_and_price: order.clone(),
        })
        .unwrap();
        assert_eq!(packet.command, 0x7bf);
        let decoded = PacketClientSetWishlistItem::try_from(&packet).unwrap();
        assert_eq!(decoded.slot_index, 29);
        assert_eq!(decoded.item_and_price, order);
    }
    for (slot_index, item_and_price) in [
        (30, None),
        (1, Some((material(65_536, 1), PRICE))),
        (1, Some((material(1, 1), Money(-1)))),
        (1, Some((material(1, 1), Money(PRICE.0 + 1)))),
    ] {
        assert!(encode_client(&ClientMessage::SetWishlistItem {
            slot_index,
            item_and_price
        })
        .is_none());
    }
    let slots = vec![
        (29, material(6401, 999), PRICE),
        (3, material(2, 1), Money(1)),
    ];
    let message = decode_server(&snapshot(slots.clone())).unwrap().unwrap();
    assert!(is_message(&message));
    assert!(matches!(message, ServerMessage::WishlistData { slots: got } if got == slots));
    assert!(
        matches!(decode_server(&snapshot(vec![])).unwrap().unwrap(), ServerMessage::WishlistData { slots } if slots.is_empty())
    );
    assert!(decode_server(&snapshot(vec![(30, material(1, 1), PRICE)])).is_err());
    assert!(decode_server(&snapshot(vec![(0, material(1, 1), PRICE); 2])).is_err());
    let mut packet = snapshot(slots);
    packet.data = packet.data.slice(..packet.data.len() - 1);
    assert!(decode_server(&packet).is_err());
}

#[test]
fn sale_snapshot_rejects_replaced_equipment_but_allows_a_stack_to_shrink() {
    let mut inventory = Inventory::default();
    let draft = sale(SOURCE);
    *inventory.get_item_slot_mut(SOURCE).unwrap() = Some(material(1, 8));
    assert_eq!(draft.current(&inventory).unwrap().get_quantity(), 8);
    *inventory.get_item_slot_mut(SOURCE).unwrap() = Some(material(2, 8));
    assert!(draft.current(&inventory).is_none());

    let weapon = ItemReference::new(ItemType::Weapon, 1);
    let slot = ItemSlot::Inventory(InventoryPageType::Equipment, 1);
    let mut equipment = EquipmentItem::new(weapon, 70).unwrap();
    let draft = Sale {
        slot,
        item: equipment.clone().into(),
        quantity: 1,
        price: PRICE,
    };
    equipment.grade = 3;
    *inventory.get_item_slot_mut(slot).unwrap() = Some(equipment.into());
    assert!(draft.current(&inventory).is_none());
}

#[test]
fn wishlist_waiter_only_completes_on_a_matching_snapshot_and_resets_per_connection() {
    let (tx, _) = tokio::sync::mpsc::unbounded_channel();
    let (replacement, _) = tokio::sync::mpsc::unbounded_channel();
    let entity = Entity::from_raw(1);
    let mut state = SetupUi::default();
    assert!(state.sync_session(Some((entity, &tx))));
    let now = Instant::now();
    state.receive_wishlist(&[(4, material(1, 3), Money(5))]);
    state.pending = Some(Pending {
        sent: now,
        reply: WaitingFor::Wish(WishChange {
            slot: 4,
            order: Some((material(1, 6), Money(10))),
        }),
    });
    state.receive_wishlist(&[(4, material(1, 3), Money(5)), (5, material(2, 1), PRICE)]);
    assert_eq!(
        state.wishlist.as_ref().unwrap()[4],
        Some((material(1, 3), Money(5)))
    );
    assert!(state.pending.as_ref().unwrap().blocks(now + REPLY_TIMEOUT));
    state.receive_wishlist(&[(4, material(1, 6), Money(10))]);
    assert_eq!(
        state.wishlist.as_ref().unwrap()[4],
        Some((material(1, 6), Money(10)))
    );
    assert!(state.wishlist.as_ref().unwrap()[5].is_none());
    assert!(state.pending.is_none());
    assert!(!state.sync_session(Some((entity, &tx))));
    assert!(state.sync_session(Some((entity, &replacement))));
    assert!(state.wishlist.is_none());
}

#[test]
fn opening_needs_settings_and_the_matching_live_store_then_follows_server_sales() {
    let mut state = SetupUi::default();
    // Settings can arrive before the character joins the world.
    state.receive_settings("Saved", &[(SOURCE, 2, Money(9))], Some("Workshop"));
    assert_eq!(state.title, "Saved");
    assert_eq!(state.saved_sales.take(), Some(vec![(SOURCE, 2, Money(9))]));
    let requested = || {
        Some(Pending {
            sent: Instant::now(),
            reply: WaitingFor::Open {
                request: Install {
                    title: "My Store".into(),
                    sales: vec![sale(SOURCE), sale(OTHER)],
                    wishlist_revision: 0,
                    buy_count: 0,
                },
                accepted: None,
            },
        })
    };
    state.pending = requested();
    let store = live("My Store", 1);
    state.observe_store(Some(store));
    assert!(state.owned.is_none());
    state.receive_settings("My Store", &[(OTHER, 5, PRICE)], Some("My Store"));
    state.observe_store(Some(store));
    assert!(
        state.owned.is_none(),
        "a saved workshop with this title is ambiguous"
    );
    assert!(state.pending.is_none());
    state.observe_store(None);
    state.pending = requested();
    state.receive_settings("My Store", &[(OTHER, 5, PRICE)], Some("Workshop"));
    state.observe_store(None);
    assert!(
        state.owned.is_none(),
        "settings alone don't confirm opening"
    );
    state.observe_store(Some(store));
    assert_eq!(state.owned, Some(store.stamp));
    assert_eq!(state.sales[0].as_ref().unwrap().wire(), (OTHER, 5, PRICE));
    assert!(state.pending.is_none());
    state.update_sales(&[(0, Some(material(1, 2)))]);
    assert_eq!(state.sales[0].as_ref().unwrap().quantity, 2);
    state.update_sales(&[(0, None)]);
    assert!(state.sales[0].is_none());
    state.pending = Some(Pending {
        sent: Instant::now(),
        reply: WaitingFor::Close,
    });
    state.observe_store(Some(store));
    assert!(state.pending.is_some());
    state.observe_store(None);
    assert!(state.pending.is_none());
    assert!(state.owned.is_none());
}

#[test]
fn offline_leaves_only_once_after_a_current_success() {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let now = Instant::now();
    let store = live("My Store", 1);
    let wait = || {
        Some(Pending {
            sent: now,
            reply: WaitingFor::Offline(store.stamp),
        })
    };
    let mut state = SetupUi {
        owned: Some(store.stamp),
        ..Default::default()
    };
    state.receive_offline(OfflineVendingResult::Success, Some(store), &tx, now);
    assert!(rx.try_recv().is_err());
    state.pending = wait();
    state.receive_offline(OfflineVendingResult::ZoneNotAllowed, Some(store), &tx, now);
    assert!(state.pending.is_none() && rx.try_recv().is_err());
    state.pending = wait();
    state.receive_offline(
        OfflineVendingResult::Success,
        Some(store),
        &tx,
        now + REPLY_TIMEOUT,
    );
    assert!(state.pending.is_none() && rx.try_recv().is_err());
    state.pending = wait();
    state.receive_offline(
        OfflineVendingResult::Success,
        Some(live("My Store", 2)),
        &tx,
        now,
    );
    assert!(state.pending.is_none() && rx.try_recv().is_err());
    state.pending = wait();
    state.receive_offline(OfflineVendingResult::Success, Some(store), &tx, now);
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientMessage::ReturnToCharacterSelect)
    ));
    state.receive_offline(OfflineVendingResult::Success, Some(store), &tx, now);
    assert!(rx.try_recv().is_err());
}
