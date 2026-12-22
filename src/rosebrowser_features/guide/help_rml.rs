use std::fmt::Write;

use bevy_egui::egui;

use crate::{
    rmlui::{push_escaped_text, Panel},
    Config,
};

use super::{load_tips, native_controls, HelpState, TipGroup};

const TIP: &str = "help-tip-row-";

#[derive(Debug, PartialEq, Eq)]
enum Action {
    Close,
    Tutorials,
    Controls(bool),
    Tip(usize, usize),
}

fn action(id: &str, groups: &[TipGroup], show_controls: bool) -> Option<Action> {
    match id {
        "help-close" => Some(Action::Close),
        "help-tutorials" => Some(Action::Tutorials),
        "help-tab-tips" => Some(Action::Controls(false)),
        "help-tab-controls" => Some(Action::Controls(true)),
        _ if !show_controls => {
            let (group, index) = id.strip_prefix(TIP)?.split_once('-')?;
            let group = group.parse::<usize>().ok()?;
            let index = index.parse::<usize>().ok()?;
            groups.get(group)?.tips.get(index)?;
            Some(Action::Tip(group, index))
        }
        _ => None,
    }
}

/// Returns true when Help hands off to the existing Fairy Tutorials catalog.
pub(super) fn present(
    panel: &mut Panel,
    open: &mut bool,
    state: &mut HelpState,
    config: &Config,
    ctx: &egui::Context,
    menu_open: bool,
    blocked: bool,
) -> bool {
    let visible = *open && !menu_open;
    let was_visible = std::mem::replace(&mut panel.visible, visible);
    let clicks = panel.take_clicks();
    if !visible {
        return false;
    }
    let groups = state
        .groups
        .get_or_insert_with(|| load_tips(config.filesystem.shared_assets()));
    if was_visible && !blocked {
        let requested = clicks
            .iter()
            .find_map(|id| action(id, groups, state.show_controls));
        match requested {
            Some(Action::Close | Action::Tutorials) => {
                panel.visible = false;
                *open = false;
                return requested == Some(Action::Tutorials);
            }
            Some(Action::Controls(show)) => state.show_controls = show,
            Some(Action::Tip(group, tip)) => state.selected = (group, tip),
            None => {}
        }
    }
    panel.set_class("help-tab-tips", "active", !state.show_controls);
    panel.set_class("help-tab-controls", "active", state.show_controls);
    panel.set_class("help-tips", "progression-hidden", state.show_controls);
    panel.set_class("help-controls", "progression-hidden", !state.show_controls);
    if state.show_controls {
        let mut markup = String::new();
        for (heading, lines) in native_controls(ctx, config) {
            push_row(&mut markup, "help-heading", heading);
            for line in lines {
                push_row(&mut markup, "help-control-line", &line);
            }
        }
        panel.set_markup("help-controls", markup);
    } else {
        let count = groups.iter().map(|group| group.tips.len()).sum::<usize>();
        panel.set_text(
            "help-tip-count",
            if count == 0 {
                "No tips available".into()
            } else {
                format!("{count} tips")
            },
        );
        panel.set_markup("help-list", tip_rows(groups, state.selected));
        let selected = groups.get(state.selected.0).and_then(|group| {
            Some((
                group.name.as_str(),
                group.tips.get(state.selected.1)?.as_str(),
            ))
        });
        let (category, text) = selected.unwrap_or(("", ""));
        panel.set_text("help-tip-category", category);
        panel.set_text("help-tip-text", text);
    }
    false
}

fn push_row(markup: &mut String, class: &str, text: &str) {
    let _ = write!(markup, r#"<div class="{class}">"#);
    push_escaped_text(markup, text);
    markup.push_str("</div>");
}

fn tip_rows(groups: &[TipGroup], selected: (usize, usize)) -> String {
    let mut markup = String::new();
    for (group_index, group) in groups.iter().enumerate() {
        push_row(&mut markup, "help-heading", &group.name);
        for (tip_index, tip) in group.tips.iter().enumerate() {
            let active = if selected == (group_index, tip_index) {
                " active"
            } else {
                ""
            };
            let _ = write!(
                markup,
                r#"<button id="{TIP}{group_index}-{tip_index}" class="progression-button help-tip{active}"><span>"#
            );
            push_escaped_text(&mut markup, tip);
            markup.push_str("</span></button>");
        }
    }
    markup
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tips_are_literal_and_only_current_rows_can_be_selected() {
        let groups = vec![TipGroup {
            name: "<More tips>".into(),
            tips: vec!["Read '{{help}}' & try it.".into()],
        }];
        let markup = tip_rows(&groups, (0, 0));
        assert!(markup.contains("&lt;More tips&gt;"));
        assert!(markup.contains("&#123;&#123;help&#125;&#125;&#39; &amp;"));
        assert_eq!(
            action("help-tip-row-0-0", &groups, false),
            Some(Action::Tip(0, 0))
        );
        assert_eq!(action("help-tip-row-0-0", &groups, true), None);
        assert_eq!(action("help-tip-row-0-9", &groups, false), None);
        assert_eq!(
            action("help-tutorials", &groups, true),
            Some(Action::Tutorials)
        );
    }
}
