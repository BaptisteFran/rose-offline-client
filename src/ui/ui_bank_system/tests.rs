use rose_data::{ItemReference, StackableItem};

use super::*;

fn stack(number: usize, quantity: u32) -> Item {
    Item::Stackable(StackableItem::new(ItemReference::material(number), quantity).unwrap())
}

#[test]
fn zuly_transfers_preserve_i64_and_require_a_positive_affordable_amount() {
    let available = Some(Money(9_007_199_254_740_999));
    assert_eq!(transfer_amount("9007199254740999", available), available);
    for input in [
        "0",
        "-1",
        "9007199254741000",
        "9223372036854775808",
        "2.5",
        "",
    ] {
        assert_eq!(transfer_amount(input, available), None);
    }
    assert_eq!(transfer_amount("1", None), None);
    assert_eq!(
        transfer_amount(" 9223372036854775807 ", Some(Money(i64::MAX))),
        Some(Money(i64::MAX))
    );
}

#[test]
fn money_amount_keys_edit_without_sending_and_confirm_against_live_balances() {
    let ctx = egui::Context::default();
    let mut state = UiStateBank::default();
    let mut dnd = UiStateDragAndDrop::default();
    let mut live = BankAmounts {
        wallet: Money(i64::MAX),
        storage: Some(Money(35)),
        slots: &[],
    };
    let mut messages = Vec::new();
    for action in [
        Action::Deposit,
        Action::Amount(AmountAction::Max),
        Action::Amount(AmountAction::Delete),
        Action::Amount(AmountAction::Digit('7')),
    ] {
        state.apply(&ctx, &mut dnd, action, live, |msg| {
            messages.push(msg);
            true
        });
    }
    assert!(messages.is_empty());
    assert_eq!(state.amount.as_ref().unwrap().input, i64::MAX.to_string());

    live.wallet = Money(i64::MAX - 1);
    state.apply(
        &ctx,
        &mut dnd,
        Action::Amount(AmountAction::Confirm),
        live,
        |_| panic!("wallet changed"),
    );
    assert!(state.amount.is_some());
    for action in [AmountAction::Max, AmountAction::Confirm] {
        state.apply(&ctx, &mut dnd, Action::Amount(action), live, |msg| {
            messages.push(msg);
            true
        });
    }
    assert!(
        matches!(messages.as_slice(), [ClientMessage::BankDepositMoney { money }] if *money == live.wallet)
    );
    assert!(state.amount.is_none());

    let mut withdraw = AmountPrompt::new(AmountKind::WithdrawMoney);
    withdraw.edit(AmountAction::Max, live);
    assert!(matches!(
        withdraw.message(live),
        Some(ClientMessage::BankWithdrawMoney { money: Money(35) })
    ));
    live.storage = Some(Money(20));
    assert!(withdraw.message(live).is_none());
    live.storage = None;
    assert!(withdraw.message(live).is_none());
}

#[test]
fn bank_withdrawal_uses_the_live_stack_and_the_wire_slot() {
    let state = UiStateBank {
        current_page: 4,
        ..Default::default()
    };
    let slot = state.wire_slot(39);
    assert_eq!(slot, 199);
    let mut slots = vec![None; BANK_SLOTS_PER_PAGE * TAB_LABELS.len()];
    let mut prompt = AmountPrompt::new(AmountKind::WithdrawItem(Withdrawal {
        slot,
        item: stack(1, 10),
    }));
    assert_eq!(prompt.input, "1");
    prompt.input = "8".into();
    slots[slot] = Some(stack(1, 6));
    fn amounts(slots: &[Option<Item>]) -> BankAmounts<'_> {
        BankAmounts {
            wallet: Money(0),
            storage: None,
            slots,
        }
    }
    assert!(
        matches!(prompt.message(amounts(&slots)), Some(ClientMessage::BankWithdrawItem { bank_slot: 199, item, is_premium: true }) if item.get_quantity() == 6)
    );
    prompt.input = "3".into();
    assert!(
        matches!(prompt.message(amounts(&slots)), Some(ClientMessage::BankWithdrawItem { item, .. }) if item.get_quantity() == 3)
    );
    slots[slot] = Some(stack(2, 6));
    assert!(prompt.message(amounts(&slots)).is_none());
}

#[test]
fn stale_activations_cannot_cross_the_pane_or_bank_session() {
    let ctx = egui::Context::default();
    let mut state = UiStateBank {
        bank_entity: Some(Entity::from_raw(1)),
        ..Default::default()
    };
    let mut dnd = UiStateDragAndDrop::default();
    let mut windows = UiStateWindows {
        bank_open: true,
        inventory_open: true,
        ..Default::default()
    };
    let live = BankAmounts {
        wallet: Money(100),
        storage: None,
        slots: &[],
    };
    let no_packets = |_| panic!("not a confirmation");
    let _ = ctx.run(egui::RawInput::default(), |ctx| {
        state.apply(ctx, &mut dnd, Action::Deposit, live, no_packets);
        state.apply(
            ctx,
            &mut dnd,
            Action::Amount(AmountAction::Max),
            live,
            no_packets,
        );
        state.amount.as_mut().unwrap().focus(ctx);
        for action in [
            Action::Sort,
            Action::Close,
            Action::Withdraw,
            Action::Page(4),
        ] {
            assert!(state.apply(ctx, &mut dnd, action, live, no_packets));
        }
        assert_eq!(state.current_page, 0);
        assert_eq!(state.amount.as_ref().unwrap().input, "100");

        let generation = state.input_generation;
        dnd.dragged_item = Some(DragAndDropId::Bank(0));
        state.close(ctx, &mut windows, &mut dnd);
        assert!(windows.inventory_open);
        assert!(!windows.bank_open);
        assert!(state.bank_entity.is_none());
        assert!(state.amount.is_none());
        assert!(dnd.dragged_item.is_none());
        assert_ne!(state.input_generation, generation);
        assert!(!ctx.memory(|mem| mem.has_focus(egui::Id::new(AMOUNT_FIELD))));
        state.apply(
            ctx,
            &mut dnd,
            Action::Amount(AmountAction::Confirm),
            live,
            no_packets,
        );

        let generation = state.input_generation;
        state.apply(ctx, &mut dnd, Action::Page(4), live, no_packets);
        assert_ne!(state.input_generation, generation);
        assert_eq!(state.wire_slot(0), 160);
        state.apply(
            ctx,
            &mut dnd,
            Action::Amount(AmountAction::Confirm),
            live,
            no_packets,
        );
    });
}
