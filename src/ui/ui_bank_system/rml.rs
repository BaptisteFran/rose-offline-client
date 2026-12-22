use crate::rmlui::{edit_in_box, with_hit_ui, Panel};

use super::*;

const WINDOW: &str = "bank-window";
const SCROLL: &str = "bank-scroll";
const AMOUNT: &str = "bank-amount";
const AMOUNT_CARD: &str = "bank-amount-card";
const AMOUNT_SCROLL: &str = "bank-amount-scroll";
const AMOUNT_VALUE: &str = "bank-amount-value";

pub(super) fn hide(panel: &mut Panel) {
    if panel.visible {
        panel.set_class(AMOUNT, "progression-hidden", true);
    }
    panel.visible = false;
    panel.take_clicks();
}

pub(super) fn show(
    ctx: &egui::Context,
    panel: &mut Panel,
    state: &mut UiStateBank,
    bank: &mut BankUi<'_, '_, '_, '_>,
    clicks: Vec<String>,
    same_session: bool,
    enabled: bool,
) -> bool {
    // Input still refers to last frame's document. Don't transfer a press
    // from a previous NPC, or mount a new window under a held pointer.
    let held_on_open = !panel.visible && ctx.input(|i| i.pointer.primary_down());
    if (panel.visible && !same_session) || held_on_open {
        hide(panel);
        return true;
    }
    let enabled = enabled && panel.visible && same_session;
    panel.visible = true;
    let was_amount = state.amount.is_some();
    let generation = state.input_generation;
    let buttons_enabled = enabled && bank.dnd.dragged_item.is_none();
    let mut action = buttons_enabled
        .then(|| {
            clicks.into_iter().find_map(|id| {
                let action = action_for_id(&id)?;
                if !action.for_amount(was_amount) {
                    return None;
                }
                let clip = match action {
                    Action::Amount(
                        AmountAction::Digit(_) | AmountAction::Delete | AmountAction::Max,
                    ) => AMOUNT_SCROLL,
                    Action::Amount(_) => AMOUNT_CARD,
                    _ => WINDOW,
                };
                panel
                    .scrolled_hit_rect(&id, clip)
                    .filter(|&rect| top_hit(ctx, panel, &id, rect))
                    .map(|_| action)
            })
        })
        .flatten();
    if let Some(amount) = state.amount.as_mut() {
        let enter = edit_amount(ctx, panel, amount, buttons_enabled);
        if enter && action.is_none() {
            action = Some(Action::Amount(AmountAction::Confirm));
        }
    }
    if action.is_some_and(|action| !bank.action(ctx, state, action)) {
        hide(panel);
        return false;
    }

    for page in 0..TAB_LABELS.len() {
        panel.set_class(
            format!("bank-tab-{page}"),
            "active",
            state.current_page == page,
        );
    }
    panel.set_text("bank-balance", balance_label(state.bank_money));
    let slots_enabled = enabled && !was_amount && generation == state.input_generation;
    let plain = ctx.input(|i| plain_slot_gesture(i.modifiers));
    for index in 0..BANK_SLOTS_PER_PAGE {
        let n = index + 1;
        let interactive = slots_enabled && state.amount.is_none();
        let slot = Slot {
            ctx,
            panel,
            n,
            interactive,
        };
        bank.slot(state, index, SlotLayout::Rml(slot), interactive && plain);
    }

    panel.set_class(AMOUNT, "progression-hidden", state.amount.is_none());
    if let Some(amount) = state.amount.as_ref() {
        draw_amount(ctx, panel, amount, bank, state.bank_money);
    }
    true
}

fn action_for_id(id: &str) -> Option<Action> {
    Some(match id {
        "bank-close" | "bank-done" => Action::Close,
        "bank-sort" => Action::Sort,
        "bank-deposit" => Action::Deposit,
        "bank-withdraw" => Action::Withdraw,
        "bank-amount-max" => Action::Amount(AmountAction::Max),
        "bank-amount-del" => Action::Amount(AmountAction::Delete),
        "bank-amount-ok" => Action::Amount(AmountAction::Confirm),
        "bank-amount-cancel" | "bank-amount-close" => Action::Amount(AmountAction::Cancel),
        id => {
            if let Some(page) = id
                .strip_prefix("bank-tab-")
                .and_then(|page| page.parse::<usize>().ok())
            {
                return (page < TAB_LABELS.len()).then_some(Action::Page(page));
            }
            let [digit @ b'0'..=b'9'] = id.strip_prefix("bank-digit-")?.as_bytes() else {
                return None;
            };
            Action::Amount(AmountAction::Digit(char::from(*digit)))
        }
    })
}

fn top_hit(ctx: &egui::Context, panel: &Panel, id: &str, rect: egui::Rect) -> bool {
    panel.hovered() == Some(id)
        && ctx.pointer_latest_pos().is_some_and(|pos| {
            rect.contains(pos) && ctx.layer_id_at(pos) == Some(egui::LayerId::background())
        })
}

pub(super) struct Slot<'a> {
    ctx: &'a egui::Context,
    panel: &'a mut Panel,
    n: usize,
    interactive: bool,
}

impl Slot<'_> {
    pub(super) fn size(&self) -> egui::Vec2 {
        self.panel
            .rect(&format!("bank-slot-{}", self.n))
            .map_or_else(|| egui::Vec2::splat(SLOT_SIZE), |rect| rect.size())
    }

    pub(super) fn draw(
        self,
        widget: DragAndDropSlot<'_>,
        generation: u64,
        can_drag: bool,
        dragged: Option<DragAndDropId>,
        accepts: impl Fn(&DragAndDropId) -> bool,
    ) -> Option<egui::Response> {
        let id = format!("bank-slot-{}", self.n);
        self.panel
            .set_slot(format!("bank-art-{}", self.n), widget.rml_visual());
        let bounds = self
            .interactive
            .then(|| {
                let rect = self.panel.rect(&id)?;
                let hit = self
                    .panel
                    .scrolled_hit_rect(&id, SCROLL)?
                    .intersect(self.panel.rect(WINDOW)?)
                    .intersect(self.ctx.screen_rect());
                hit.is_positive().then_some((rect, hit))
            })
            .flatten();
        let hovered = bounds.is_some_and(|(_, hit)| top_hit(self.ctx, self.panel, &id, hit));
        self.panel.set_class(
            id.as_str(),
            "bank-drop-active",
            hovered && can_drag && dragged.as_ref().is_some_and(&accepts),
        );
        let (rect, hit) = bounds?;
        let response = with_hit_ui(self.ctx, &format!("{id}-{generation}"), rect, true, |ui| {
            ui.set_clip_rect(hit);
            widget
                .rml_hit_only(can_drag, hovered)
                .show_filtered(ui, accepts)
        });
        hovered.then_some(response)
    }
}

fn edit_amount(
    ctx: &egui::Context,
    panel: &Panel,
    amount: &mut AmountPrompt,
    enabled: bool,
) -> bool {
    let id = egui::Id::new(AMOUNT_FIELD);
    let Some(rect) = panel.rect(AMOUNT_FIELD).filter(|rect| {
        enabled
            && panel.scrolled_hit_rect(AMOUNT_FIELD, AMOUNT_SCROLL) == Some(*rect)
            && ctx.screen_rect().contains_rect(*rect)
            && ctx.layer_id_at(rect.center()).is_some_and(|layer| {
                layer == egui::LayerId::background()
                    || layer == egui::LayerId::new(egui::Order::Background, id.with("rmlui-editor"))
            })
    }) else {
        blur_amount(ctx);
        return false;
    };
    let (pressed, primary, enter) = ctx.input(|i| {
        (
            i.pointer.any_pressed(),
            i.pointer.button_pressed(egui::PointerButton::Primary),
            i.key_pressed(egui::Key::Enter),
        )
    });
    let had_focus = ctx.memory(|mem| mem.has_focus(id));
    let inside = ctx
        .pointer_latest_pos()
        .is_some_and(|pos| rect.contains(pos));
    if pressed && !(inside && (had_focus || top_hit(ctx, panel, AMOUNT_FIELD, rect))) {
        // Clicking an unrelated control must get that control, not the editor.
        blur_amount(ctx);
        amount.focus_on_show = false;
        return false;
    }
    if amount.focus_on_show {
        amount.focus(ctx);
    } else if primary && top_hit(ctx, panel, AMOUNT_FIELD, rect) {
        ctx.memory_mut(|mem| mem.request_focus(id));
    }
    if ctx.memory(|mem| mem.has_focus(id)) {
        let response = edit_in_box(
            ctx,
            id,
            rect,
            true,
            amount
                .text_edit()
                .text_color(egui::Color32::from_rgb(245, 237, 218)),
        );
        return enter && had_focus && response.lost_focus();
    }
    false
}

fn draw_amount(
    ctx: &egui::Context,
    panel: &mut Panel,
    amount: &AmountPrompt,
    bank: &BankUi<'_, '_, '_, '_>,
    bank_money: Option<Money>,
) {
    let live = bank.amounts(bank_money);
    let item = amount.item(live);
    panel.set_text("bank-amount-title", amount.title());
    panel.set_class(AMOUNT_CARD, "item-amount", item.is_some());
    panel.set_class("bank-amount-item", "progression-hidden", item.is_none());
    if let Some(item) = item {
        panel.set_text("bank-amount-name", item_name(bank.game_data, item));
        let mut visual =
            DragAndDropSlot::item_visual(Some(item), None, bank.game_data, bank.ui_resources);
        visual.quantity = None;
        panel.set_slot("bank-amount-art", visual);
    }
    let editing = ctx.memory(|mem| mem.has_focus(egui::Id::new(AMOUNT_FIELD)));
    panel.set_class(AMOUNT_FIELD, "editing", editing);
    panel.set_class(AMOUNT_VALUE, "editing", editing);
    panel.set_text(AMOUNT_VALUE, amount.input.as_str());
    panel.set_text("bank-amount-help", amount.help(live));
    panel.set_class(
        "bank-amount-ok",
        "disabled",
        amount.confirmed_amount(live).is_none(),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slot_and_amount_field_ids_are_never_actions() {
        for id in [
            "bank-root",
            "bank-slot-1",
            AMOUNT_FIELD,
            AMOUNT_VALUE,
            "bank-digit-10",
            "bank-tab-5",
        ] {
            assert_eq!(action_for_id(id), None, "{id}");
        }
        assert_eq!(
            action_for_id("bank-digit-9"),
            Some(Action::Amount(AmountAction::Digit('9')))
        );
        assert_eq!(action_for_id("bank-tab-4"), Some(Action::Page(4)));
    }
}
