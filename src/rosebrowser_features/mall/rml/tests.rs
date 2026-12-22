use rose_data::{ItemReference, ItemType, StackableItem};
use rose_game_common::messages::server::MallCatalogEntry;

use super::*;

fn primary(pressed: bool) -> egui::Event {
    egui::Event::PointerButton {
        pos: egui::Pos2::ZERO,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    }
}

fn one_binding(id: &str, revision: u64, target: Target) -> Bindings {
    let mut targets = Targets {
        revision,
        ..Default::default()
    };
    targets.add(id, target);
    targets.bindings
}

#[test]
fn a_held_confirmation_cannot_follow_a_reused_button() {
    let id = "item-mall-confirm-buy";
    let first = one_binding(id, 1, Target::Do(Action::ConfirmBuy(7)));
    let replacement = one_binding(id, 1, Target::Do(Action::ConfirmBuy(9)));
    let mut clicks = Clicks::default();
    clicks.publish(first.clone(), &[], false);
    clicks.publish(first.clone(), &[primary(true)], true);
    clicks.publish(replacement.clone(), &[], true);
    clicks.publish(first.clone(), &[], true);
    clicks.publish(first.clone(), &[primary(false)], true);
    assert!(clicks.resolve(id, &first).is_none());

    clicks.publish(first.clone(), &[primary(true), primary(false)], true);
    assert!(clicks.resolve(id, &replacement).is_none());
    assert!(matches!(
        clicks.resolve(id, &first),
        Some(Target::Do(Action::ConfirmBuy(7)))
    ));
}

#[test]
fn a_collect_click_cannot_survive_a_server_update_or_window_reopen() {
    let id = "item-mall-collect-4";
    let old = one_binding(id, 1, Target::Do(Action::Collect(4)));
    let replacement = one_binding(id, 2, Target::Do(Action::Collect(4)));
    let mut state = State::default();
    state.clicks.publish(old.clone(), &[], false);
    // The runtime saw the release before the new slot contents were mounted.
    state
        .clicks
        .publish(replacement.clone(), &[primary(true), primary(false)], true);
    assert!(state.clicks.resolve(id, &replacement).is_none());

    state
        .clicks
        .publish(replacement.clone(), &[primary(true), primary(false)], true);
    assert!(matches!(
        state.clicks.resolve(id, &replacement),
        Some(Target::Do(Action::Collect(4)))
    ));
    state.forget_input();
    state.clicks.publish(replacement.clone(), &[], false);
    assert!(state.clicks.resolve(id, &replacement).is_none());
}

#[test]
fn checkout_open_requires_a_press_on_the_ready_control() {
    let id = "item-mall-checkout-open";
    let endpoint = CheckoutEndpoint::parse("https://example.com/checkout").unwrap();
    let ready = one_binding(
        id,
        1,
        Target::Checkout(CheckoutAction::Open, Some(endpoint)),
    );
    let mut clicks = Clicks::default();
    clicks.publish(Bindings::new(), &[], false);
    clicks.publish(ready.clone(), &[primary(true)], true);
    clicks.publish(ready.clone(), &[primary(false)], true);
    assert!(clicks.resolve(id, &ready).is_none());

    clicks.publish(ready.clone(), &[primary(true)], true);
    clicks.publish(ready.clone(), &[], false);
    clicks.publish(ready.clone(), &[primary(false)], true);
    assert!(clicks.resolve(id, &ready).is_none());
}

#[test]
fn sparse_search_results_clamp_the_page_and_escape_filter_labels() {
    let mut page = 5;
    assert_eq!(
        page_bounds(PAGE_SIZE + 1, &mut page),
        (PAGE_SIZE..PAGE_SIZE + 1, 2)
    );
    assert_eq!(page, 1);
    assert_eq!(page_bounds(0, &mut page), (0..0, 1));
    assert_eq!(page, 0);

    let category = "Tools <button id=\"fake\">& {{text}}";
    let snapshot = Snapshot::new(
        &[MallCatalogEntry {
            catalog_id: 7,
            display_name: "A Tool".into(),
            category: category.into(),
            item: Item::Stackable(
                StackableItem::new(ItemReference::new(ItemType::Consumable, 10), 1).unwrap(),
            ),
            price_points: 10,
            is_new: true,
        }],
        100,
        &[],
        None,
    );
    let mut targets = Targets::default();
    let markup = filters(
        &snapshot,
        &Browser::default(),
        BTreeSet::new(),
        &mut targets,
    );
    assert!(markup
        .contains("Tools &lt;button id=&quot;fake&quot;&gt;&amp; &#123;&#123;text&#125;&#125;"));
    assert!(!markup.contains("id=\"fake\""));
    assert!(matches!(
        targets.bindings.get("item-mall-category-0").map(|binding| &binding.target),
        Some(Target::Category(Category::Server(name))) if name == category
    ));
}
