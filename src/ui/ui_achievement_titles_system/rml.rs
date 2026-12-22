use std::fmt::Write;

use crate::rmlui::Panel;

use super::{
    bonuses_text, indentation, Controls, Request, Selection, TitleCategory, TitlesView, NO_TITLES,
};

#[derive(Default)]
pub(super) struct TitlesPanel {
    category: Option<TitleCategory>,
    catalog_present: bool,
    rows: Vec<RowVisual>,
    controls: Controls,
}

#[derive(Default, PartialEq, Eq)]
struct RowVisual {
    status: &'static str,
    selected: bool,
    parent: bool,
}

impl TitlesPanel {
    pub(super) fn draw(
        &mut self,
        panel: &mut Panel,
        open: &mut bool,
        selection: &mut Selection,
        view: TitlesView<'_>,
        enabled: bool,
        catalog_changed: bool,
    ) -> Option<Request> {
        let was_visible = panel.visible;
        let clicks = panel.take_clicks();
        let mut request = None;
        // Use the controls the player actually saw. A server update can arrive between click and dispatch.
        if let Some(click) = clicks.first().filter(|_| was_visible && enabled) {
            match click.as_str() {
                "titles-close" => {
                    *open = false;
                    panel.visible = false;
                    return None;
                }
                "titles-challenge" => {
                    selection.set_category(TitleCategory::Challenge);
                }
                "titles-event" => {
                    selection.set_category(TitleCategory::Event);
                }
                "titles-equip" => {
                    request = self
                        .controls
                        .equip
                        .filter(|id| selection.selected == Some(*id))
                        .map(Request::Equip);
                }
                "titles-remove" if self.controls.remove => request = Some(Request::Remove),
                row => {
                    if let Some(id) = row
                        .strip_prefix("titles-row-")
                        .and_then(|id| id.parse().ok())
                    {
                        if view
                            .rows(selection.category)
                            .iter()
                            .any(|&(row, _)| row == id)
                        {
                            selection.selected = Some(id);
                        }
                    }
                }
            }
        }
        panel.visible = true;
        let rows = view.rows(selection.category);
        let selected = selection.resolve(rows);
        let title = selected.and_then(|id| view.title(id));
        let parent = title.map(|title| title.parent_id);
        let remount = !was_visible
            || catalog_changed
            || self.category != Some(selection.category)
            || self.catalog_present != view.catalog.is_some();
        if remount {
            self.category = Some(selection.category);
            self.catalog_present = view.catalog.is_some();
            // Replace the viewport on category changes so the first selected title is in view.
            panel.set_structure("titles-list", list_markup(rows), Vec::new());
            self.rows.resize_with(rows.len(), RowVisual::default);
        }
        let pair = view.equipped();
        for (&(id, _), previous) in rows.iter().zip(&mut self.rows) {
            let Some(title) = view.title(id) else {
                continue;
            };
            if remount {
                let key = format!("titles-name-{id}");
                panel.set_text(&key, title.name.as_str());
                panel.set_property(key, "color", color(title.color));
            }
            let visual = RowVisual {
                status: view.row_status(id, title, pair),
                selected: selected == Some(id),
                parent: parent == Some(id),
            };
            if remount || *previous != visual {
                let key = format!("titles-row-{id}");
                panel.set_class(&key, "selected", visual.selected);
                panel.set_class(key, "selected-parent", visual.parent);
                panel.set_text(format!("titles-state-{id}"), visual.status);
                *previous = visual;
            }
        }
        if rows.is_empty() {
            panel.set_text(
                "titles-list-empty",
                if view.catalog.is_some() {
                    NO_TITLES
                } else {
                    ""
                },
            );
        }
        let challenge = selection.category == TitleCategory::Challenge;
        panel.set_class("titles-challenge", "active", challenge);
        panel.set_class("titles-event", "active", !challenge);
        panel.set_class("titles-details", "progression-hidden", title.is_none());
        if let Some((id, title)) = selected.zip(title) {
            panel.set_text("titles-selected-name", title.name.as_str());
            panel.set_property("titles-selected-name", "color", color(title.color));
            panel.set_text("titles-selected-description", title.description.as_str());
            panel.set_text("titles-selected-progress", view.progress_text(id, title));
            panel.set_text("titles-selected-bonuses", bonuses_text(&title.bonuses));
        }
        let equipped = view.equipped_text();
        let message = view.message();
        panel.set_class("titles-equipped", "progression-hidden", equipped.is_none());
        panel.set_text("titles-equipped", equipped.unwrap_or_default());
        panel.set_class("titles-status", "progression-hidden", message.is_empty());
        panel.set_text("titles-status", message);
        self.controls = view.controls(selected);
        panel.set_class("titles-equip", "disabled", self.controls.equip.is_none());
        panel.set_class("titles-remove", "disabled", !self.controls.remove);

        request
    }
}

fn color([r, g, b]: [u8; 3]) -> String {
    format!("#{r:02x}{g:02x}{b:02x}")
}

fn list_markup(rows: &[(u16, usize)]) -> String {
    let mut markup = String::from(r#"<div id="titles-list-scroll" class="progression-scroll">"#);
    if rows.is_empty() {
        markup.push_str(r#"<div id="titles-list-empty" class="progression-empty"/>"#);
    }
    for &(id, depth) in rows {
        // Only numeric IDs and indentation enter the structure. Text is installed separately.
        let padding = 8 + indentation(depth);
        let _ = write!(
            markup,
            r#"<button type="button" class="titles-row" id="titles-row-{id}" style="padding-left:{padding}dp;"><span id="titles-name-{id}" class="titles-name"/><span id="titles-state-{id}" class="titles-row-state"/></button>"#
        );
    }
    markup.push_str("</div>");
    markup
}
