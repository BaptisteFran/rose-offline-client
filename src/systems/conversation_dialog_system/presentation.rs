use bevy_egui::egui::{self, Color32, Stroke};

use crate::resources::UiTheme;

use super::{DialogChoice, GeneratedDialog, MESSAGE_BODY_COLOR};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Surface {
    Egui,
    #[cfg(feature = "rmlui")]
    Rml,
}

#[derive(Default)]
pub(super) struct InputPage {
    pub(super) revision: u64,
    presented: Option<(Surface, u64)>,
    held_across_change: bool,
    #[cfg(feature = "rmlui")]
    queued_for: Option<(Surface, u64)>,
}

impl InputPage {
    pub(super) fn advance(&mut self) {
        self.revision = self.revision.wrapping_add(1);
    }

    pub(super) fn can_click(&self, surface: Surface) -> bool {
        let page = Some((surface, self.revision));
        if self.presented != page || self.held_across_change {
            return false;
        }
        #[cfg(feature = "rmlui")]
        if surface == Surface::Rml {
            return self.queued_for == page;
        }
        true
    }

    pub(super) fn present(&mut self, surface: Option<Surface>, primary_down: bool) {
        let page = surface.map(|surface| (surface, self.revision));
        let unchanged = page.is_some() && self.presented == page;
        #[cfg(feature = "rmlui")]
        {
            // RmlUi queues activations against the OLD layout before applying the new page.
            self.queued_for = page.filter(|_| unchanged && !self.held_across_change);
        }
        // A release may arrive on a reused button after the page changes, even if its label matches.
        self.held_across_change = primary_down && (!unchanged || self.held_across_change);
        self.presented = page;
    }
}

pub(super) fn show_egui(
    ctx: &egui::Context,
    title: &str,
    dialog: &GeneratedDialog,
    theme: UiTheme,
    revision: u64,
    enabled: bool,
) -> (Option<DialogChoice>, bool) {
    let mut choice = None;
    let mut dialog_has_focus = false;
    let mut open = true;
    let screen = ctx.screen_rect();
    let width = (screen.width() - 12.0).clamp(0.0, 450.0);
    let content_width = (width - 10.0).max(0.0);
    let rgba = Color32::from_rgba_unmultiplied;
    let (panel, edge, well, ink) = match theme {
        UiTheme::Modern => (
            rgba(7, 42, 47, 237),
            rgba(223, 206, 155, 148),
            rgba(5, 35, 39, 166),
            Color32::from_rgb(245, 237, 218),
        ),
        UiTheme::Classic => (
            rgba(50, 50, 50, 179),
            Color32::BLACK,
            rgba(40, 40, 40, 102),
            Color32::WHITE,
        ),
    };
    let frame = egui::Frame::none()
        .fill(panel)
        .stroke(Stroke::new(1.0_f32, edge))
        .rounding(if theme == UiTheme::Modern { 8.0 } else { 5.0 })
        .inner_margin(5.0);
    egui::Window::new(egui::RichText::new(title).color(ink))
        .id(egui::Id::new("rose_native_conversation"))
        .frame(frame)
        .open(&mut open)
        .enabled(enabled)
        .collapsible(false)
        .resizable(false)
        .default_pos([
            screen.center().x - width / 2.0,
            screen.top() + screen.height() * 0.30,
        ])
        .min_width(0.0)
        .default_width(content_width)
        .show(ctx, |ui| {
            ui.set_width(content_width);
            egui::ScrollArea::vertical()
                .id_source(revision)
                .max_height(screen.height() * 0.55)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                        if !dialog.message.text.is_empty() {
                            let message_width = (ui.available_width() - 20.0).max(0.0);
                            let mut message = dialog.message.clone();
                            for section in &mut message.sections {
                                if section.format.color == MESSAGE_BODY_COLOR {
                                    section.format.color = ink;
                                }
                            }
                            dialog_has_focus |= egui::Frame::none()
                                .fill(well)
                                .rounding(4.0)
                                .inner_margin(egui::style::Margin::symmetric(10.0, 8.0))
                                .show(ui, |ui| {
                                    ui.set_width(message_width);
                                    ui.set_min_height(64.0);
                                    ui.add(egui::Label::new(message).wrap(true)).has_focus()
                                })
                                .inner;
                            ui.add_space(3.0);
                        }

                        let min_height = style_replies(ui, theme, ink);
                        let replies = dialog.responses.iter().enumerate().map(|(index, reply)| {
                            (
                                format!("{}. {}", index + 1, reply.text),
                                DialogChoice::Reply(index),
                            )
                        });
                        for (label, action) in
                            replies.chain([("0. Close".into(), DialogChoice::Close)])
                        {
                            let row = ui.add(
                                egui::Button::new(label)
                                    .wrap(true)
                                    .min_size(egui::vec2(ui.available_width(), min_height)),
                            );
                            dialog_has_focus |= row.has_focus();
                            if row.clicked() && choice.is_none() {
                                choice = Some(action);
                            }
                        }
                    });
                });
        });
    if !open {
        choice = Some(DialogChoice::Close);
    }
    (choice, dialog_has_focus)
}

fn style_replies(ui: &mut egui::Ui, theme: UiTheme, ink: Color32) -> f32 {
    let rgba = Color32::from_rgba_unmultiplied;
    let (fill, hover, border, edge, focus_ink, padding, min_height) = match theme {
        UiTheme::Modern => (
            rgba(31, 88, 87, 122),
            rgba(53, 119, 109, 166),
            rgba(223, 206, 155, 64),
            rgba(223, 206, 155, 148),
            ink,
            egui::vec2(12.0, 11.0),
            44.0,
        ),
        UiTheme::Classic => (
            Color32::TRANSPARENT,
            rgba(40, 40, 40, 166),
            Color32::TRANSPARENT,
            Color32::TRANSPARENT,
            Color32::YELLOW,
            egui::vec2(5.0, 3.0),
            24.0,
        ),
    };
    ui.spacing_mut().item_spacing.y = 4.0;
    ui.spacing_mut().button_padding = padding;
    let widgets = &mut ui.visuals_mut().widgets;
    for (visuals, fill, border, ink) in [
        (&mut widgets.inactive, fill, border, ink),
        (&mut widgets.hovered, hover, edge, focus_ink),
        (&mut widgets.active, hover, edge, focus_ink),
    ] {
        visuals.weak_bg_fill = fill;
        visuals.bg_stroke = Stroke::new(1.0_f32, border);
        visuals.fg_stroke.color = ink;
        visuals.rounding = egui::Rounding::same(4.0);
        visuals.expansion = 0.0;
    }
    min_height
}

#[cfg(feature = "rmlui")]
pub(super) mod rml {
    use std::fmt::Write;

    use crate::{
        rmlui::{push_escaped_text, Panel, RmlUiPort},
        ui::{native_ui_blocks_rml_pointer, UiStateDragAndDrop, UiStateWindows},
    };

    use super::{egui, DialogChoice, GeneratedDialog, InputPage, Surface, MESSAGE_BODY_COLOR};

    const REPLY_PREFIX: &str = "npc-chat-reply-";

    pub(in super::super) struct Frame<'a> {
        panel: &'a mut Panel,
        enabled: bool,
    }

    impl<'a> Frame<'a> {
        pub(in super::super) fn new(
            port: &'a mut RmlUiPort,
            ctx: &egui::Context,
            windows: &UiStateWindows,
            dnd: &UiStateDragAndDrop,
            pointer_available: bool,
        ) -> Option<Self> {
            if !port.conversation.ready {
                hide(&mut port.conversation);
                return None;
            }
            let enabled = pointer_available
                && !port.native_pointer_blocked()
                && dnd.dragged_item.is_none()
                && (!port.conversation.visible
                    || !native_ui_blocks_rml_pointer(ctx, windows, dnd, port));
            Some(Self {
                panel: &mut port.conversation,
                enabled,
            })
        }

        pub(in super::super) fn take_choice(
            &mut self,
            input: &InputPage,
            replies: usize,
        ) -> Option<DialogChoice> {
            let clicks = self.panel.take_clicks();
            if self.panel.visible && self.enabled && input.can_click(Surface::Rml) {
                // Only one action belongs to this page; never replay the rest on its successor.
                clicks.iter().find_map(|id| choice_from_id(id, replies))
            } else {
                None
            }
        }

        pub(in super::super) fn present(
            self,
            input: &mut InputPage,
            dialog: Option<(&str, &GeneratedDialog)>,
            primary_down: bool,
            raise: bool,
        ) {
            let Some((title, dialog)) = dialog else {
                hide(self.panel);
                input.present(None, primary_down);
                return;
            };
            // The runtime hides popup documents under the launcher without clearing their open state.
            self.panel.visible = true;
            self.panel.raise_requested = raise;
            self.panel.set_text("npc-chat-title", title);
            self.panel.set_class(
                "npc-chat-message",
                "progression-hidden",
                dialog.message.text.is_empty(),
            );
            self.panel
                .set_markup("npc-chat-message", message_markup(&dialog.message));
            self.panel
                .set_markup("npc-chat-replies", replies_markup(dialog));
            input.present(self.enabled.then_some(Surface::Rml), primary_down);
        }
    }

    pub(in super::super) fn hide(panel: &mut Panel) {
        panel.visible = false;
        panel.raise_requested = false;
        panel.take_clicks();
    }

    fn choice_from_id(id: &str, replies: usize) -> Option<DialogChoice> {
        match id {
            "npc-chat-close" | "npc-chat-end" => Some(DialogChoice::Close),
            id => {
                let index = id.strip_prefix(REPLY_PREFIX)?.parse::<usize>().ok()?;
                (index < replies).then_some(DialogChoice::Reply(index))
            }
        }
    }

    fn message_markup(message: &egui::text::LayoutJob) -> String {
        let mut markup = String::new();
        for section in &message.sections {
            let color = section.format.color;
            let color_override = color != MESSAGE_BODY_COLOR;
            let emphasis = section.format.italics;
            // The same parsed runs drive both presenters; only the known palette and emphasis
            // can contribute style attributes. All actual message content stays literal.
            if color_override || emphasis {
                markup.push_str("<span style=\"");
                if color_override {
                    let _ = write!(
                        markup,
                        "color:#{:02x}{:02x}{:02x};",
                        color.r(),
                        color.g(),
                        color.b()
                    );
                }
                if emphasis {
                    markup.push_str("font-weight:bold;");
                }
                markup.push_str("\">");
            }
            push_escaped_text(&mut markup, &message.text[section.byte_range.clone()]);
            if color_override || emphasis {
                markup.push_str("</span>");
            }
        }
        markup
    }

    fn replies_markup(dialog: &GeneratedDialog) -> String {
        let mut markup = String::new();
        for (index, response) in dialog.responses.iter().enumerate() {
            let _ = write!(
                markup,
                r#"<button id="{REPLY_PREFIX}{index}" class="npc-chat-reply"><span>{}. "#,
                index + 1
            );
            push_escaped_text(&mut markup, &response.text);
            markup.push_str("</span></button>");
        }
        markup
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use crate::systems::conversation_dialog_system::{
            message_layout_job, GeneratedDialogResponse,
        };

        #[test]
        fn rml_message_and_reply_markup_keep_text_literal() {
            let message =
                message_layout_job("Hi {FC=2}{sf}<A & B>{/sf}{/fc}{br}<REVIVE_ZONE> {{x}}");
            assert_eq!(
                message_markup(&message),
                "Hi <span style=\"color:#ffe678;font-weight:bold;\">&lt;A &amp; B&gt;</span>\n&lt;REVIVE_ZONE&gt; &#123;&#123;x&#125;&#125;",
            );
            let dialog = GeneratedDialog {
                message,
                responses: vec![GeneratedDialogResponse {
                    text: "<Other> & {{data}}".into(),
                    action_function: String::new(),
                    menu_index: 0,
                }],
            };
            assert_eq!(
                replies_markup(&dialog),
                "<button id=\"npc-chat-reply-0\" class=\"npc-chat-reply\"><span>1. &lt;Other&gt; &amp; &#123;&#123;data&#125;&#125;</span></button>",
            );
        }

        #[test]
        fn rml_activation_resolves_only_the_current_buttons() {
            assert_eq!(
                choice_from_id("npc-chat-reply-0", 1),
                Some(DialogChoice::Reply(0))
            );
            assert_eq!(choice_from_id("npc-chat-reply-0", 0), None);
            assert_eq!(choice_from_id("npc-chat-reply-2", 2), None);
            assert_eq!(choice_from_id("npc-chat-reply-invalid", 2), None);
            assert_eq!(choice_from_id("npc-chat-titlebar", 2), None);
            for id in ["npc-chat-close", "npc-chat-end"] {
                assert_eq!(choice_from_id(id, 0), Some(DialogChoice::Close));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn egui_does_not_inherit_a_press_held_across_pages() {
        let mut input = InputPage::default();
        input.present(Some(Surface::Egui), false);
        assert!(input.can_click(Surface::Egui));
        input.advance();
        assert!(!input.can_click(Surface::Egui));
        input.present(Some(Surface::Egui), true);
        assert!(!input.can_click(Surface::Egui));
        input.present(Some(Surface::Egui), false);
        assert!(input.can_click(Surface::Egui));
    }

    #[cfg(feature = "rmlui")]
    #[test]
    fn rml_discards_the_outgoing_pages_queue_and_releases() {
        let mut input = InputPage::default();
        input.present(Some(Surface::Rml), false);
        input.present(Some(Surface::Rml), false);
        assert!(input.can_click(Surface::Rml));

        // The next NPC or Lua menu reuses the same reply IDs.
        input.advance();
        assert!(!input.can_click(Surface::Rml));
        input.present(Some(Surface::Rml), true);
        assert!(!input.can_click(Surface::Rml));
        input.present(Some(Surface::Rml), false);
        assert!(!input.can_click(Surface::Rml));
        input.present(Some(Surface::Rml), false);
        assert!(input.can_click(Surface::Rml));

        input.present(None, false);
        assert!(!input.can_click(Surface::Rml));
        input.present(Some(Surface::Rml), false);
        assert!(!input.can_click(Surface::Rml));
    }
}
