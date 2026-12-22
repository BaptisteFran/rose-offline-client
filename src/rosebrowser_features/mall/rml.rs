use std::{
    borrow::Cow,
    collections::{BTreeSet, HashMap},
    fmt::Write,
    ops::Range,
};

use crate::{
    resources::{UiResources, UiSpriteSheetType},
    rmlui::{edit_in_box, push_escaped_text, Panel, SlotVisual},
};

use super::{
    checkout::Progress, egui, offer_price_text, purchase_name, subcategory, Action, Browser,
    Category, CheckoutAction, CheckoutEndpoint, Item, ItemDatabase, MallUiState, Offer,
    PreviewRequests, Snapshot,
};

const SEARCH: &str = "item-mall-search";
const CLOSE: &str = "item-mall-close";
const CONTENT: &str = "item-mall-content";
const RESULTS: &str = "item-mall-results";
const LIST: &str = "item-mall-list";
const TRY_ON: &str = "item-mall-try-on";
// RmlUi lays out every mounted row and the host measures registered icon boxes.
const PAGE_SIZE: usize = 24;

pub(super) struct Inputs<'a, 'w> {
    pub items: Option<&'a ItemDatabase>,
    pub ui: Option<&'a UiResources>,
    pub preview: &'a PreviewRequests<'w>,
    pub connected: bool,
    pub checkout_endpoint: Result<&'a CheckoutEndpoint, &'static str>,
}

#[derive(Default)]
pub(super) struct State {
    clicks: Clicks,
    revision: u64,
    page: usize,
    selected_purchase: Option<usize>,
}

impl State {
    pub(super) fn invalidate_model(&mut self) {
        self.revision = self.revision.wrapping_add(1);
    }

    pub(super) fn forget_input(&mut self) {
        self.clicks = Clicks::default();
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RowKey {
    Offer(i32),
    Purchase(usize),
}

#[derive(Clone, PartialEq, Eq)]
enum Target {
    Close,
    ClearSearch,
    Purchases(bool),
    Sort(bool),
    Category(Category),
    Subcategory(Category, Option<&'static str>),
    Page(usize),
    Select(RowKey),
    Do(Action),
    Checkout(CheckoutAction, Option<CheckoutEndpoint>),
}

#[derive(Clone, PartialEq, Eq)]
struct Binding {
    revision: u64,
    target: Target,
}

type Bindings = HashMap<String, Binding>;

#[derive(Default)]
struct Targets {
    revision: u64,
    bindings: Bindings,
}

impl Targets {
    fn add(&mut self, id: impl Into<String>, target: Target) {
        // Close still works if a server reply arrived this frame.
        let revision = if matches!(target, Target::Close) {
            0
        } else {
            self.revision
        };
        self.bindings
            .insert(id.into(), Binding { revision, target });
    }

    fn button(&mut self, panel: &mut Panel, id: &str, target: Option<Target>) {
        panel.set_class(id, "disabled", target.is_none());
        if let Some(target) = target {
            self.add(id, target);
        }
    }
}

#[derive(Default)]
struct Clicks {
    shown: Bindings,
    held: Option<Bindings>,
    released: Bindings,
}

impl Clicks {
    fn shown_target(&self, id: &str, live: &Bindings) -> Option<&Target> {
        let shown = self.shown.get(id)?;
        (live.get(id) == Some(shown)).then_some(&shown.target)
    }

    fn resolve(&self, id: &str, live: &Bindings) -> Option<&Target> {
        let released = self.released.get(id)?;
        (self.shown.get(id) == Some(released) && live.get(id) == Some(released))
            .then_some(&released.target)
    }

    fn publish(&mut self, next: Bindings, events: &[egui::Event], enabled: bool) {
        self.released.clear();
        if !enabled {
            self.held = None;
        } else {
            // The runtime processes these pointer events against the old DOM before
            // mounting `next`, then delivers its verified click IDs on the next update.
            for event in events {
                match event {
                    egui::Event::PointerButton {
                        button: egui::PointerButton::Primary,
                        pressed,
                        ..
                    } => {
                        if *pressed {
                            self.held = Some(self.shown.clone());
                        } else if let Some(held) = self.held.take() {
                            self.released.extend(held);
                        }
                    }
                    egui::Event::PointerGone => self.held = None,
                    _ => {}
                }
            }
            // A press that began on a different item, confirmation, or disabled
            // control must not become actionable just because the ID is reused.
            if let Some(held) = &mut self.held {
                held.retain(|id, binding| next.get(id) == Some(binding));
            }
        }
        self.shown = next;
    }
}

pub(super) fn hide(panel: &mut Panel) {
    panel.visible = false;
    panel.take_clicks();
}

pub(super) fn blur_search(ctx: &egui::Context) {
    ctx.memory_mut(|memory| memory.surrender_focus(egui::Id::new(SEARCH)));
}

pub(super) fn present(
    ctx: &egui::Context,
    panel: &mut Panel,
    state: &mut MallUiState,
    open: &mut bool,
    blocked: bool,
    inputs: Inputs<'_, '_>,
) -> Option<Action> {
    let clicks = panel.take_clicks();
    let interactive = panel.visible && !blocked;
    panel.visible = true;
    let mut targets = Targets {
        revision: state.rml.revision,
        ..Default::default()
    };
    targets.add(CLOSE, Target::Close);
    let idle = inputs.connected && state.idle();
    draw_toolbar(ctx, panel, state, &mut targets, &inputs, idle, interactive);

    let snapshot = state.snapshot.as_ref();
    let confirmation = state.confirmation.and_then(|id| snapshot?.offer(id));
    hidden(panel, "item-mall-confirmation", confirmation.is_none());
    if let Some(entry) = confirmation {
        panel.set_text(
            "item-mall-confirm-text",
            format!(
                "Buy {} for {} points?",
                entry.display_name, entry.price_points
            ),
        );
        targets.button(
            panel,
            "item-mall-confirm-buy",
            idle.then_some(Target::Do(Action::ConfirmBuy(entry.catalog_id))),
        );
        targets.add(
            "item-mall-confirm-cancel",
            Target::Do(Action::CancelBuy(entry.catalog_id)),
        );
    }

    let browse = snapshot.filter(|_| confirmation.is_none() && inputs.connected);
    hidden(panel, "item-mall-browser", browse.is_none());
    if draw_search(
        ctx,
        panel,
        &mut state.browser.search,
        interactive && browse.is_some(),
    ) {
        state.rml.page = 0;
    }
    if let Some(snapshot) = browse {
        draw_browser(
            panel,
            &mut state.browser,
            &mut state.rml,
            snapshot,
            &mut targets,
            &inputs,
            idle,
        );
    } else {
        panel.set_structure(RESULTS, String::new(), Vec::new());
    }

    if interactive && panel.hovered() == Some(TRY_ON) && !targets.bindings.contains_key(TRY_ON) {
        egui::show_tooltip_at_pointer(ctx, egui::Id::new(TRY_ON), |ui| {
            ui.label("This item does not show on your character");
        });
    }
    let clicked = |id| state.rml.clicks.resolve(id, &targets.bindings);
    if interactive
        && clicks
            .iter()
            .any(|id| matches!(clicked(id), Some(Target::Close)))
    {
        *open = false;
        hide(panel);
        blur_search(ctx);
        return None;
    }
    let target = interactive
        .then(|| clicks.iter().find_map(|id| clicked(id).cloned()))
        .flatten();
    let gesture = if interactive && target.is_none() {
        preview_gesture(ctx, panel, &state.rml.clicks, &targets.bindings)
    } else {
        None
    };
    ctx.input(|input| {
        state
            .rml
            .clicks
            .publish(targets.bindings, &input.events, interactive)
    });
    if let Some(key) = gesture {
        select(&mut state.browser, &mut state.rml, key);
        let item = match key {
            RowKey::Offer(id) => &snapshot?.offer(id)?.item,
            RowKey::Purchase(slot) => snapshot?.storage.get(&slot)?,
        };
        return Some(Action::TryOn(item.clone()));
    }

    match target? {
        Target::Close => unreachable!(),
        Target::ClearSearch => {
            state.browser.search.clear();
            state.rml.page = 0;
            ctx.memory_mut(|memory| memory.request_focus(egui::Id::new(SEARCH)));
        }
        Target::Purchases(purchases) if state.browser.purchases != purchases => {
            state.browser.purchases = purchases;
            state.rml.page = 0;
        }
        Target::Sort(alphabetical) if state.browser.alphabetical != alphabetical => {
            state.browser.alphabetical = alphabetical;
            state.rml.page = 0;
        }
        Target::Category(category) if state.browser.category != category => {
            state.browser.category = category;
            state.browser.subcategory = None;
            state.rml.page = 0;
        }
        Target::Subcategory(_, subcategory) if state.browser.subcategory != subcategory => {
            state.browser.subcategory = subcategory;
            state.rml.page = 0;
        }
        Target::Page(page) => state.rml.page = page,
        Target::Select(key) => select(&mut state.browser, &mut state.rml, key),
        Target::Do(action) => return Some(action),
        Target::Checkout(action, _) => return Some(Action::Checkout(action)),
        _ => {}
    }
    None
}

fn hidden(panel: &mut Panel, id: &str, value: bool) {
    panel.set_class(id, "progression-hidden", value);
}

fn optional_text(panel: &mut Panel, id: &str, text: Option<impl Into<String>>) {
    hidden(panel, id, text.is_none());
    panel.set_text(id, text.map_or_else(String::new, Into::into));
}

fn draw_toolbar(
    ctx: &egui::Context,
    panel: &mut Panel,
    state: &MallUiState,
    targets: &mut Targets,
    inputs: &Inputs<'_, '_>,
    idle: bool,
    interactive: bool,
) {
    panel.set_text(
        "item-mall-points",
        state.snapshot.as_ref().map_or_else(
            || "— points".into(),
            |snapshot| format!("{} points", snapshot.points),
        ),
    );
    targets.button(
        panel,
        "item-mall-refresh",
        idle.then_some(Target::Do(Action::Refresh)),
    );
    let checkout_idle = idle && state.confirmation.is_none();
    let endpoint = inputs.checkout_endpoint.ok();
    let request = endpoint.filter(|_| checkout_idle && state.checkout.can_request());
    targets.button(
        panel,
        "item-mall-buy-points",
        request.map(|endpoint| Target::Checkout(CheckoutAction::Request, Some(endpoint.clone()))),
    );
    if let Err(reason) = inputs.checkout_endpoint {
        if interactive && panel.hovered() == Some("item-mall-buy-points") {
            egui::show_tooltip_at_pointer(ctx, egui::Id::new("item-mall-checkout-hint"), |ui| {
                ui.label(reason)
            });
        }
    }

    optional_text(panel, "item-mall-notice", state.notice);
    optional_text(
        panel,
        "item-mall-status",
        if !inputs.connected {
            Some("No game connection.")
        } else {
            state
                .pending
                .map(super::Pending::status)
                .or_else(|| state.snapshot.is_none().then_some("Catalog not loaded."))
        },
    );
    let progress = state.checkout.progress();
    hidden(panel, "item-mall-checkout", progress.is_none());
    if let Some(progress) = progress {
        panel.set_text("item-mall-checkout-status", progress.message());
        let show_actions = !matches!(progress, Progress::Draining);
        hidden(panel, "item-mall-checkout-actions", !show_actions);
        let open = match progress {
            Progress::Ready(intent) if checkout_idle && endpoint == Some(intent) => {
                Some(Target::Checkout(CheckoutAction::Open, Some(intent.clone())))
            }
            _ => None,
        };
        targets.button(panel, "item-mall-checkout-open", open);
        if show_actions {
            targets.add(
                "item-mall-checkout-cancel",
                Target::Checkout(CheckoutAction::Cancel, None),
            );
        }
    }
}

fn draw_search(ctx: &egui::Context, panel: &mut Panel, search: &mut String, enabled: bool) -> bool {
    let Some(rect) = panel.rect(SEARCH).filter(|rect| {
        enabled
            && panel
                .rect(CONTENT)
                .is_some_and(|viewport| viewport.contains_rect(*rect))
    }) else {
        blur_search(ctx);
        panel.set_class(SEARCH, "item-mall-focused", false);
        return false;
    };
    let id = egui::Id::new(SEARCH);
    let hovered = panel.hovered() == Some(SEARCH);
    if !hovered && ctx.input(|input| input.pointer.any_pressed()) {
        blur_search(ctx);
    }
    let editable = hovered || ctx.memory(|memory| memory.has_focus(id));
    let response = edit_in_box(
        ctx,
        id,
        rect,
        editable,
        egui::TextEdit::singleline(search)
            .hint_text("Search items…")
            .char_limit(40)
            .interactive(editable),
    );
    panel.set_class(SEARCH, "item-mall-focused", response.has_focus());
    response.changed()
}

fn preview_gesture(
    ctx: &egui::Context,
    panel: &Panel,
    clicks: &Clicks,
    live: &Bindings,
) -> Option<RowKey> {
    let id = panel.hovered()?;
    let Target::Select(key) = clicks.shown_target(id, live)? else {
        return None;
    };
    let rect = panel
        .scrolled_hit_rect(id, LIST)?
        .intersect(panel.rect(CONTENT)?);
    ctx.input(|input| input.events.iter().any(|event| matches!(event,
        egui::Event::PointerButton { button: egui::PointerButton::Secondary, pressed: true, modifiers, pos }
            if modifiers.shift && rect.contains(*pos)
    ))).then_some(*key)
}

fn select(browser: &mut Browser, state: &mut State, key: RowKey) {
    match key {
        RowKey::Offer(id) => browser.selected = Some(id),
        RowKey::Purchase(slot) => state.selected_purchase = Some(slot),
    }
}

enum Row<'a> {
    Offer(&'a Offer),
    Purchase {
        slot: usize,
        item: &'a Item,
        name: Cow<'a, str>,
    },
}

impl Row<'_> {
    fn key(&self) -> RowKey {
        match self {
            Self::Offer(offer) => RowKey::Offer(offer.entry.catalog_id),
            Self::Purchase { slot, .. } => RowKey::Purchase(*slot),
        }
    }

    fn name(&self) -> &str {
        match self {
            Self::Offer(offer) => &offer.entry.display_name,
            Self::Purchase { name, .. } => name,
        }
    }

    fn item(&self) -> &Item {
        match self {
            Self::Offer(offer) => &offer.entry.item,
            Self::Purchase { item, .. } => item,
        }
    }
}

fn page_bounds(total: usize, page: &mut usize) -> (Range<usize>, usize) {
    let pages = total.div_ceil(PAGE_SIZE).max(1);
    *page = (*page).min(pages - 1);
    let start = *page * PAGE_SIZE;
    (start..start.saturating_add(PAGE_SIZE).min(total), pages)
}

fn draw_browser(
    panel: &mut Panel,
    browser: &mut Browser,
    state: &mut State,
    snapshot: &Snapshot,
    targets: &mut Targets,
    inputs: &Inputs<'_, '_>,
    idle: bool,
) {
    let purchases = browser.purchases;
    for (id, value) in [("item-mall-catalog", false), ("item-mall-purchases", true)] {
        targets.add(id, Target::Purchases(value));
        panel.set_class(id, "active", value == purchases);
    }
    panel.set_text(
        "item-mall-purchases-label",
        format!("Purchases ({})", snapshot.storage.len()),
    );
    targets.button(
        panel,
        "item-mall-search-clear",
        (!browser.search.is_empty()).then_some(Target::ClearSearch),
    );
    hidden(panel, "item-mall-sort", purchases);
    hidden(panel, "item-mall-categories", purchases);
    if !purchases {
        for (id, value) in [
            ("item-mall-sort-recommended", false),
            ("item-mall-sort-az", true),
        ] {
            targets.add(id, Target::Sort(value));
            panel.set_class(id, "active", value == browser.alphabetical);
        }
        browser.normalize_category(snapshot);
        let subs = browser.subcategories(snapshot);
        panel.set_markup(
            "item-mall-filter-options",
            filters(snapshot, browser, subs, targets),
        );
    }

    let search = browser.search.to_lowercase();
    let terms: Vec<_> = search.split_whitespace().collect();
    let rows: Vec<_> = if purchases {
        snapshot
            .storage
            .iter()
            .filter_map(|(&slot, item)| {
                let name = purchase_name(item, inputs.items);
                let search_name = name.to_lowercase();
                terms
                    .iter()
                    .all(|term| search_name.contains(term))
                    .then_some(Row::Purchase { slot, item, name })
            })
            .collect()
    } else {
        browser
            .catalog_rows(snapshot, &terms)
            .map(Row::Offer)
            .collect()
    };
    let (range, pages) = page_bounds(rows.len(), &mut state.page);
    let page = &rows[range];
    let wanted = if purchases {
        state.selected_purchase.map(RowKey::Purchase)
    } else {
        browser.selected.map(RowKey::Offer)
    };
    let selected = page
        .iter()
        .find(|row| Some(row.key()) == wanted)
        .or_else(|| page.first());
    if let Some(row) = selected {
        select(browser, state, row.key());
    } else if purchases {
        state.selected_purchase = None;
    } else {
        browser.selected = None;
    }

    let title: Cow<'_, str> = if purchases {
        "Purchases".into()
    } else if let Some(sub) = browser.subcategory {
        format!("{} / {sub}", browser.category.label()).into()
    } else {
        browser.category.label().into()
    };
    panel.set_text("item-mall-results-title", title);
    panel.set_text("item-mall-results-count", format!("{} items", rows.len()));
    hidden(panel, "item-mall-pager", pages == 1);
    panel.set_text("item-mall-page", format!("{} / {pages}", state.page + 1));
    targets.button(
        panel,
        "item-mall-page-prev",
        state.page.checked_sub(1).map(Target::Page),
    );
    targets.button(
        panel,
        "item-mall-page-next",
        (state.page + 1 < pages).then_some(Target::Page(state.page + 1)),
    );
    let empty = if !purchases {
        "No catalog items match this view."
    } else if snapshot.storage.is_empty() {
        "Nothing to collect. Purchased items wait here until you collect them."
    } else {
        "No purchase matches your search."
    };
    draw_rows(
        panel,
        page,
        selected.map(Row::key),
        empty,
        targets,
        inputs,
        idle,
    );
    draw_details(panel, selected, snapshot.points, targets, inputs, idle);
}

fn filter_button(markup: &mut String, id: &str, label: &str, sub: bool, active: bool) {
    let kind = if sub { " item-mall-subcategory" } else { "" };
    let active = if active { " active" } else { "" };
    let _ = write!(
        markup,
        r#"<button id="{id}" class="progression-button item-mall-filter{kind}{active}"><span>"#
    );
    push_escaped_text(markup, label);
    markup.push_str("</span></button>");
}

fn filters(
    snapshot: &Snapshot,
    browser: &Browser,
    subs: BTreeSet<&'static str>,
    targets: &mut Targets,
) -> String {
    let mut markup = String::new();
    let categories = [("item-mall-category-all".into(), Category::All)]
        .into_iter()
        .chain(
            snapshot
                .has_featured()
                .then(|| ("item-mall-category-featured".into(), Category::Featured)),
        )
        .chain(snapshot.categories.iter().enumerate().map(|(index, name)| {
            (
                format!("item-mall-category-{index}"),
                Category::Server(name.clone()),
            )
        }));
    for (id, category) in categories {
        let active = category == browser.category;
        filter_button(&mut markup, &id, category.label(), false, active);
        if active && subs.len() > 1 {
            let types =
                [("item-mall-subcategory-all".into(), None)]
                    .into_iter()
                    .chain(subs.iter().enumerate().map(|(index, &sub)| {
                        (format!("item-mall-subcategory-{index}"), Some(sub))
                    }));
            for (id, sub) in types {
                filter_button(
                    &mut markup,
                    &id,
                    sub.unwrap_or("All types"),
                    true,
                    sub == browser.subcategory,
                );
                targets.add(id, Target::Subcategory(category.clone(), sub));
            }
        }
        targets.add(id, Target::Category(category));
    }
    markup
}

fn icon_visual(item: &Item, inputs: &Inputs<'_, '_>) -> SlotVisual {
    let sprite = inputs
        .items
        .and_then(|items| items.get_base_item(item.get_item_reference()))
        .and_then(|base| {
            inputs
                .ui?
                .get_sprite_by_index(UiSpriteSheetType::Item, base.icon_index as usize)
        });
    SlotVisual {
        sprite,
        ..Default::default()
    }
}

fn draw_rows(
    panel: &mut Panel,
    rows: &[Row<'_>],
    selected: Option<RowKey>,
    empty: &str,
    targets: &mut Targets,
    inputs: &Inputs<'_, '_>,
    idle: bool,
) {
    // Replace the inner scroll viewport on page/filter changes. Selection and
    // button state publish as classes so they don't reset its scroll position.
    let mut markup = format!(r#"<div id="{LIST}" class="progression-scroll item-mall-list">"#);
    let mut boxes = vec![LIST.to_owned()];
    if rows.is_empty() {
        markup.push_str(r#"<div class="progression-empty">"#);
        push_escaped_text(&mut markup, empty);
        markup.push_str("</div>");
    }
    for row in rows {
        let key = row.key();
        let id = match key {
            RowKey::Offer(id) => format!("item-mall-offer-{id}"),
            RowKey::Purchase(slot) => format!("item-mall-purchase-{slot}"),
        };
        let art = format!("{id}-icon");
        let _ = write!(
            markup,
            r#"<div class="item-mall-row"><button id="{id}" class="progression-button item-mall-entry"><div class="progression-slot item-mall-icon"><div id="{art}" class="progression-art"/><div class="item-mall-placeholder">?</div></div><div class="item-mall-entry-info"><div class="item-mall-entry-name">"#
        );
        push_escaped_text(&mut markup, row.name());
        markup.push_str(r#"</div><div class="item-mall-entry-meta">"#);
        match row {
            Row::Offer(offer) => {
                let price = offer.entry.price_points;
                if price > 0 {
                    let _ = write!(markup, "{price} pts");
                } else {
                    markup.push_str("Unavailable");
                }
                if offer.entry.is_new {
                    markup.push_str(r#" <span class="item-mall-new">NEW</span>"#);
                }
            }
            Row::Purchase { item, .. } => {
                let _ = write!(markup, "×{}", item.get_quantity());
            }
        }
        markup.push_str("</div></div></button>");
        panel.set_class(&id, "item-mall-selected", selected == Some(key));
        let visual = icon_visual(row.item(), inputs);
        panel.set_class(&id, "item-mall-missing-icon", visual.sprite.is_none());
        panel.set_slot(&art, visual);
        targets.add(&id, Target::Select(key));
        boxes.extend([id, art]);
        if let RowKey::Purchase(slot) = key {
            let collect = format!("item-mall-collect-{slot}");
            let _ = write!(
                markup,
                r#"<button id="{collect}" class="progression-button item-mall-row-collect"><span>Collect</span></button>"#
            );
            targets.button(
                panel,
                &collect,
                idle.then_some(Target::Do(Action::Collect(slot))),
            );
        }
        markup.push_str("</div>");
    }
    markup.push_str("</div>");
    panel.set_structure(RESULTS, markup, boxes);
}

fn draw_details(
    panel: &mut Panel,
    selected: Option<&Row<'_>>,
    points: i64,
    targets: &mut Targets,
    inputs: &Inputs<'_, '_>,
    idle: bool,
) {
    hidden(panel, "item-mall-detail-empty", selected.is_some());
    hidden(panel, "item-mall-detail", selected.is_none());
    let Some(row) = selected else { return };
    let item = row.item();
    let visual = icon_visual(item, inputs);
    panel.set_class(
        "item-mall-detail-icon",
        "item-mall-missing-icon",
        visual.sprite.is_none(),
    );
    panel.set_slot("item-mall-detail-art", visual);
    panel.set_text("item-mall-detail-name", row.name());
    optional_text(
        panel,
        "item-mall-description",
        inputs
            .items
            .and_then(|items| items.get_base_item(item.get_item_reference()))
            .map(|base| base.description.as_str())
            .filter(|text| !text.is_empty()),
    );
    match row {
        Row::Offer(offer) => {
            let entry = &offer.entry;
            let price = entry.price_points;
            hidden(panel, "item-mall-buy", false);
            hidden(panel, "item-mall-collect", true);
            panel.set_text(
                "item-mall-detail-path",
                format!("{} / {}", entry.category, offer.subcategory),
            );
            panel.set_text("item-mall-detail-price", offer_price_text(price, points));
            targets.button(
                panel,
                "item-mall-buy",
                (idle && price > 0 && price <= points)
                    .then_some(Target::Do(Action::AskBuy(entry.catalog_id))),
            );
        }
        Row::Purchase { slot, .. } => {
            hidden(panel, "item-mall-buy", true);
            hidden(panel, "item-mall-collect", false);
            panel.set_text(
                "item-mall-detail-path",
                format!("Purchases / {}", subcategory(item, inputs.items)),
            );
            panel.set_text(
                "item-mall-detail-price",
                format!("Owned ×{} · Collect to inventory", item.get_quantity()),
            );
            targets.button(
                panel,
                "item-mall-collect",
                idle.then_some(Target::Do(Action::Collect(*slot))),
            );
        }
    }
    let can_try = inputs
        .items
        .is_some_and(|items| inputs.preview.can_preview(item, items));
    targets.button(
        panel,
        TRY_ON,
        can_try.then(|| Target::Do(Action::TryOn(item.clone()))),
    );
}

#[cfg(test)]
mod tests;
