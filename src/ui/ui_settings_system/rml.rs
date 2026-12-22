use std::{collections::BTreeMap, fmt::Write};

use super::{draw_page, OptionsForm, UiStateSettings, PAGES};
use crate::{
    rmlui::{push_escaped_text, Panel},
    ui::UiStateWindows,
    Config,
};
use bevy_egui::egui;

struct RmlOptions<'a> {
    panel: &'a mut Panel,
    clicks: Vec<String>,
    changes: BTreeMap<String, String>,
    markup: String,
}

impl RmlOptions<'_> {
    fn clicked(&self, id: &str) -> bool {
        self.clicks.iter().any(|click| click == id)
    }
}

impl OptionsForm for RmlOptions<'_> {
    fn checkbox(&mut self, id: &str, label: &str, value: &mut bool, enabled: bool) -> bool {
        let id = format!("options-{id}");
        let changed = enabled && self.clicked(&id);
        if changed {
            *value = !*value;
        }
        let _ = write!(
            self.markup,
            r#"<button id="{id}" class="options-check"><span id="{id}-box" class="options-check-box"><span class="options-tick"/></span><span class="options-check-label">"#
        );
        push_escaped_text(&mut self.markup, label);
        self.markup.push_str("</span></button>");
        self.panel.set_class(&id, "checked", *value);
        self.panel.set_class(&id, "disabled", !enabled);
        changed
    }

    fn select(
        &mut self,
        id: &str,
        label: &str,
        choices: &[&str],
        selected: usize,
        enabled: bool,
    ) -> Option<usize> {
        let id = format!("options-{id}");
        self.markup
            .push_str("<div class=\"options-row\"><div class=\"options-label\">");
        push_escaped_text(&mut self.markup, label);
        let _ = write!(
            self.markup,
            "</div><div class=\"options-select-wrap\"><select id=\"{id}\">"
        );
        for (index, label) in choices.iter().enumerate() {
            let _ = write!(
                self.markup,
                "<option value=\"{index}\" id=\"{id}-choice-{index}\">"
            );
            push_escaped_text(&mut self.markup, label);
            self.markup.push_str("</option>");
        }
        self.markup
            .push_str("</select><span class=\"options-select-chevron\">▾</span></div></div>");
        let changed = self
            .changes
            .get(&id)
            .and_then(|value| value.parse::<usize>().ok())
            .filter(|&index| enabled && index < choices.len() && index != selected);
        self.panel
            .set_form_control(id, changed.unwrap_or(selected).to_string(), !enabled);
        changed
    }

    fn slider(&mut self, id: &str, label: &str, value: &mut u8) -> bool {
        let id = format!("options-{id}");
        let current = *value;
        if let Some(new_value) = self
            .changes
            .get(&id)
            .and_then(|value| value.parse::<f32>().ok())
            .filter(|value| (0.0..=100.0).contains(value))
        {
            *value = new_value.round() as u8;
        }
        self.markup
            .push_str("<div class=\"options-row options-volume\"><div class=\"options-label\">");
        push_escaped_text(&mut self.markup, label);
        let _ = write!(self.markup, "</div><input id=\"{id}\" type=\"range\" min=\"0\" max=\"100\" step=\"1\" /><div class=\"options-percent\" id=\"{id}-value\" /></div>");
        self.panel
            .set_text(format!("{id}-value"), format!("{value}%"));
        self.panel.set_form_control(id, value.to_string(), false);
        current != *value
    }

    fn hint(&mut self, text: &str) {
        self.markup.push_str("<div class=\"options-hint\">");
        push_escaped_text(&mut self.markup, text);
        self.markup.push_str("</div>");
    }

    fn detail(&mut self, id: &str, label: &str, text: &str) {
        let id = format!("options-detail-{id}");
        self.markup
            .push_str("<div class=\"options-row\"><div class=\"options-label\">");
        push_escaped_text(&mut self.markup, label);
        let _ = write!(
            self.markup,
            "</div><div class=\"options-detail\" id=\"{id}\" /></div>"
        );
        self.panel.set_text(id, text);
    }

    fn button(&mut self, id: &str, label: &str) -> bool {
        let id = format!("options-{id}");
        let _ = write!(
            self.markup,
            "<button class=\"options-button options-action\" id=\"{id}\"><span>"
        );
        push_escaped_text(&mut self.markup, label);
        self.markup.push_str("</span></button>");
        self.clicked(&id)
    }
}

pub(crate) fn draw_rml_options(
    ctx: &egui::Context,
    panel: &mut Panel,
    state: &mut UiStateSettings,
    windows: &mut UiStateWindows,
    config: &mut Config,
    account_name: Option<&str>,
    website: Option<&url::Url>,
) -> bool {
    let clicks = panel.take_clicks();
    let changes = panel.take_form_changes();
    if clicks.iter().any(|id| id == "options-close") {
        windows.settings_open = false;
    }
    panel.visible = windows.settings_open;
    if !panel.visible {
        return false;
    }
    windows.menu_open = false;

    if let Some(&(page, _, _)) = PAGES
        .iter()
        .find(|(_, id, _)| clicks.iter().any(|click| click == *id))
    {
        state.page = page;
    }
    for &(page, id, _) in PAGES {
        panel.set_class(id, "active", page == state.page);
    }
    let mut form = RmlOptions {
        panel,
        clicks,
        changes,
        markup: "<div id=\"options-scroll\">".into(),
    };
    let changed = draw_page(ctx, &mut form, state, config, account_name, website);
    form.markup.push_str("</div>");
    form.panel
        .set_structure("options-content", form.markup, Vec::new());
    changed
}
