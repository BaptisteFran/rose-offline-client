use std::fmt::Write;

use crate::rmlui::{edit_in_box, push_escaped_text, Panel};

use super::{
    egui, empty_catalog_label, lesson_badge, lesson_groups, lessons, CatalogAction, CatalogState,
    GuideCard, HudAction, Model, Session, StepView,
};

const SEARCH: &str = "arua-catalog-search";
const LESSON_PREFIX: &str = "arua-catalog-lesson-";

pub(super) fn blur_search(ctx: &egui::Context) {
    ctx.memory_mut(|memory| memory.surrender_focus(egui::Id::new(SEARCH)));
}

fn hidden(panel: &mut Panel, id: &str, hidden: bool) {
    panel.set_class(id, "arua-hidden", hidden);
}

pub(super) fn draw_guide(
    panel: &mut Panel,
    card: Option<GuideCard>,
    previous: Option<GuideCard>,
    enabled: bool,
) -> Option<HudAction> {
    let clicks = panel.take_clicks();
    panel.visible = card.is_some();
    let card = card?;
    hidden(panel, "arua-offer", !matches!(card, GuideCard::Offer(_)));
    hidden(
        panel,
        "arua-step-window",
        !matches!(card, GuideCard::Step(_)),
    );
    match card {
        GuideCard::Offer(id) => panel.set_text("arua-offer-title", &lessons()[id].title),
        GuideCard::Step(active) => {
            let step = StepView::new(active);
            panel.set_text("arua-step-title", step.title);
            panel.set_text("arua-step-text", step.text);
            panel.set_text(
                "arua-step-number",
                format!("{} / {}", step.number, step.count),
            );
            let status = step.status();
            hidden(panel, "arua-step-status", status.is_none());
            panel.set_text("arua-step-status", status.unwrap_or_default());
            panel.set_class("arua-step-status", "arua-checked", step.checked);
            hidden(panel, "arua-step-hint", !step.dungeon_hint);
            hidden(panel, "arua-step-open", step.panel.is_none());
            if let Some((_, label)) = step.panel {
                panel.set_text("arua-step-open-label", format!("Open {label}"));
            }
            panel.set_text("arua-step-next-label", step.next_label());
        }
    }

    // Activations arrive on the next update. If the offer or step changed,
    // the old button must not act on the replacement card.
    let previous = previous.filter(|_| enabled)?;
    clicks.iter().find_map(|id| guide_click(previous, card, id))
}

fn guide_click(previous: GuideCard, current: GuideCard, id: &str) -> Option<HudAction> {
    match (previous, current) {
        (GuideCard::Offer(old), GuideCard::Offer(lesson)) if old == lesson => match id {
            "arua-offer-start" => Some(HudAction::Start(lesson)),
            "arua-offer-dismiss" => Some(HudAction::Dismiss(lesson)),
            _ => None,
        },
        (GuideCard::Step(old), GuideCard::Step(active))
            if (old.lesson, old.step) == (active.lesson, active.step) =>
        {
            // Use the step as it appeared when the player clicked, even if a
            // gameplay observation has just turned « Skip step » into « Next ».
            let step = StepView::new(old);
            match id {
                "arua-step-open" => step.panel.map(|(panel, _)| HudAction::Open(panel)),
                "arua-step-next" => Some(HudAction::Advance(step.waiting)),
                "arua-step-pause" => Some(HudAction::Pause),
                "arua-step-all" => Some(HudAction::Catalog),
                _ => None,
            }
        }
        _ => None,
    }
}

pub(super) fn draw_catalog(
    ctx: &egui::Context,
    panel: &mut Panel,
    session: &mut Session,
    state: &mut CatalogState,
    enabled: bool,
) -> CatalogAction {
    panel.visible = true;
    let clicks = panel.take_clicks();
    let clicked = |id| enabled && clicks.iter().any(|click| click == id);
    if clicked("arua-catalog-close")
        || (enabled
            && ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape)))
    {
        return CatalogAction::Close;
    }
    if clicked("arua-catalog-suggestions") {
        session.set_suggestions(!session.model.saved.suggestions);
    }
    draw_search(ctx, panel, &mut state.search, enabled);
    let groups = lesson_groups(&state.search);
    if enabled {
        if let Some(id) = clicks
            .iter()
            .filter_map(|id| id.strip_prefix(LESSON_PREFIX)?.parse::<usize>().ok())
            .find(|id| groups.iter().any(|(_, group)| group.contains(id)))
        {
            if lessons()[id].web_only() {
                state.read_web_lesson = !state.read_web_lesson;
            } else {
                return CatalogAction::Start(id);
            }
        }
    }

    panel.set_text(
        "arua-catalog-suggestions-mark",
        if session.model.saved.suggestions {
            "✓"
        } else {
            ""
        },
    );
    hidden(
        panel,
        "arua-catalog-storage",
        session.file.is_some() && !session.storage_error,
    );
    panel.set_structure(
        "arua-catalog-list",
        catalog_markup(&session.model, &groups, state.read_web_lesson),
        Vec::new(),
    );
    CatalogAction::KeepOpen
}

fn draw_search(ctx: &egui::Context, panel: &mut Panel, search: &mut String, enabled: bool) {
    let Some(rect) = panel.rect(SEARCH).filter(|_| enabled) else {
        blur_search(ctx);
        panel.set_class(SEARCH, "arua-focused", false);
        return;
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
            .hint_text("Find a tutorial…")
            .interactive(editable),
    );
    panel.set_class(SEARCH, "arua-focused", response.has_focus());
}

fn catalog_markup(model: &Model, groups: &[(&str, Vec<usize>)], read_web: bool) -> String {
    if groups.is_empty() {
        return format!("<div class=\"arua-note\">{}</div>", empty_catalog_label());
    }
    let mut markup = String::new();
    for (category, group) in groups {
        markup.push_str("<div class=\"arua-category\">");
        push_escaped_text(&mut markup, category);
        markup.push_str("</div>");
        for &id in group {
            let lesson = &lessons()[id];
            let _ = write!(markup, "<button id=\"{LESSON_PREFIX}{id}\" class=\"progression-button arua-lesson\"><span class=\"arua-lesson-title\">");
            push_escaped_text(&mut markup, &lesson.title);
            let _ = write!(
                markup,
                "</span><span class=\"arua-lesson-badge\">{}</span></button>",
                lesson_badge(model, id)
            );
            if lesson.web_only() && read_web {
                markup.push_str("<div class=\"arua-reading\"><div class=\"arua-note\">The native client doesn’t support a second character in the same window.</div>");
                for (index, step) in lesson.steps.iter().enumerate() {
                    let _ = write!(markup, "<div class=\"arua-reading-step\">{}. ", index + 1);
                    push_escaped_text(&mut markup, &step.text);
                    markup.push_str("</div>");
                }
                markup.push_str("</div>");
            }
        }
    }
    markup
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rosebrowser_features::guide::progress::Active;

    #[test]
    fn ignores_replaced_arua_cards_and_uses_the_clicked_steps_action() {
        let lesson = lessons()
            .iter()
            .position(|lesson| lesson.id == "first-steps")
            .unwrap();
        let active = Active {
            lesson,
            step: 0,
            checked: false,
        };
        let old = GuideCard::Step(active);
        let checked = GuideCard::Step(Active {
            checked: true,
            ..active
        });
        let next = GuideCard::Step(Active { step: 1, ..active });
        assert!(guide_click(old, next, "arua-step-next").is_none());
        assert!(matches!(
            guide_click(old, checked, "arua-step-next"),
            Some(HudAction::Advance(true))
        ));
        assert!(matches!(
            guide_click(checked, checked, "arua-step-next"),
            Some(HudAction::Advance(false))
        ));
        assert!(guide_click(GuideCard::Offer(lesson), old, "arua-offer-start").is_none());
    }
}
