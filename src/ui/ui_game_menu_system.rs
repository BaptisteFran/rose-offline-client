use bevy::prelude::{Assets, EventWriter, Res, ResMut};
use bevy_egui::{egui, EguiContexts};

use crate::{
    resources::{HotkeysConfig, UiResources},
    rmlui::RmlUiPort,
    rosebrowser_features::admin::AdminMenu,
    ui::{
        rose_style,
        widgets::{DataBindings, Dialog},
        UiSoundEvent, UiStateWindows,
    },
    Config,
};

use super::ui_drag_and_drop_system::native_modal_open;

const IID_BTN_CHAR: i32 = 10;
const IID_BTN_ITEM: i32 = 11;
const IID_BTN_SKILL: i32 = 12;
const IID_BTN_QUEST: i32 = 13;
const IID_BTN_CLAN: i32 = 15;
const IID_BTN_OPTION: i32 = 18;
const IID_BTN_EXIT: i32 = 19;

fn consume_hotkeys(ctx: &egui::Context, hotkeys: &HotkeysConfig, state: &mut UiStateWindows) {
    if ctx.wants_keyboard_input() {
        return;
    }

    ctx.input_mut(|input| {
        for (shortcut, open) in [
            (&hotkeys.character, &mut state.character_info_open),
            (&hotkeys.inventory, &mut state.inventory_open),
            (&hotkeys.clan, &mut state.clan_open),
            (&hotkeys.skills, &mut state.skill_list_open),
            (&hotkeys.quests, &mut state.quest_list_open),
            (&hotkeys.settings, &mut state.settings_open),
            (&hotkeys.exit, &mut state.exit_open),
        ] {
            if input.consume_shortcut(shortcut) {
                *open = !*open;
            }
        }
    });
}

fn draw_native_menu(ctx: &egui::Context, state: &mut UiStateWindows, admin: &mut AdminMenu) {
    egui::Window::new("Rose Menu")
        .anchor(egui::Align2::RIGHT_BOTTOM, [-10.0, -10.0])
        .frame(rose_style::panel())
        .title_bar(false)
        .auto_sized()
        .show(ctx, |ui| {
            let toggle = if state.menu_open {
                "Menu ▾"
            } else {
                "Menu ▴"
            };
            if ui.add(rose_style::button(toggle)).clicked() {
                state.menu_open = !state.menu_open;
            }
            if !state.menu_open {
                return;
            }

            let height = (ctx.screen_rect().height() - 70.0).clamp(30.0, 360.0);
            egui::ScrollArea::vertical()
                .max_height(height)
                .show(ui, |ui| {
                    for (label, active, inverted) in [
                        ("Chat", &mut state.chat_hidden, true),
                        ("Character", &mut state.character_info_open, false),
                        ("Inventory", &mut state.inventory_open, false),
                        ("Quest List", &mut state.quest_list_open, false),
                        ("Clan", &mut state.clan_open, false),
                        ("Friends", &mut state.friends_open, false),
                        ("Skill List", &mut state.skill_list_open, false),
                        ("Pet", &mut state.pet_open, false),
                        ("Item Mall", &mut state.item_mall_open, false),
                        ("Minimap", &mut state.minimap_hidden, true),
                        ("Settings", &mut state.settings_open, false),
                        ("Help", &mut state.help_open, false),
                        ("System Menu", &mut state.exit_open, false),
                    ] {
                        let mut button = rose_style::button(label).min_size(egui::vec2(100.0, 0.0));
                        if *active != inverted {
                            button = button.fill(ui.visuals().selection.bg_fill);
                        }
                        if ui.add(button).clicked() {
                            *active = !*active;
                        }
                    }
                    admin.draw_button(ui);
                });
        });
}

fn draw_legacy_menu(
    ctx: &egui::Context,
    dialog: &Dialog,
    state: &mut UiStateWindows,
    ui_sound_events: &mut EventWriter<UiSoundEvent>,
    admin: &mut AdminMenu,
) {
    let actions = [
        (IID_BTN_CHAR, &mut state.character_info_open),
        (IID_BTN_ITEM, &mut state.inventory_open),
        (IID_BTN_SKILL, &mut state.skill_list_open),
        (IID_BTN_QUEST, &mut state.quest_list_open),
        (IID_BTN_CLAN, &mut state.clan_open),
        (IID_BTN_OPTION, &mut state.settings_open),
        (IID_BTN_EXIT, &mut state.exit_open),
    ];
    let mut responses = actions.each_ref().map(|(id, _)| (*id, None));

    let menu = egui::Window::new("Game Menu")
        .frame(egui::Frame::none())
        .open(&mut state.menu_open)
        .title_bar(false)
        .resizable(false)
        .fixed_pos([dialog.adjust_x, dialog.adjust_y])
        .default_width(dialog.width)
        .default_height(dialog.height)
        .show(ctx, |ui| {
            let mut bindings = responses.each_mut().map(|(id, response)| (*id, response));
            dialog.draw(
                ui,
                DataBindings {
                    sound_events: Some(ui_sound_events),
                    response: &mut bindings,
                    ..Default::default()
                },
                |_, _| {},
            );
        });

    for ((_, open), (_, response)) in actions.into_iter().zip(responses) {
        if response.is_some_and(|response| response.clicked()) {
            *open = !*open;
        }
    }
    if state.menu_open {
        if let Some(menu) = menu {
            admin.draw_legacy_button(ctx, menu.response.rect);
        }
    }
}

fn apply_rml_menu_clicks(
    state: &mut UiStateWindows,
    clicks: Vec<String>,
    mut toggle_admin: impl FnMut(),
) {
    for id in clicks {
        if id == "hud-menu-toggle" {
            state.menu_open = !state.menu_open;
            break;
        }
        if !state.menu_open {
            break;
        }
        let open = match id.as_str() {
            "hud-menu-chat" => &mut state.chat_hidden,
            "hud-menu-character" => &mut state.character_info_open,
            "hud-menu-inventory" => &mut state.inventory_open,
            "hud-menu-quest-list" => &mut state.quest_list_open,
            "hud-menu-clan" => &mut state.clan_open,
            "hud-menu-friendlist" => &mut state.friends_open,
            "hud-menu-skill-list" => &mut state.skill_list_open,
            "hud-menu-pet" => &mut state.pet_open,
            "hud-menu-item-mall" => &mut state.item_mall_open,
            "hud-menu-minimap" => &mut state.minimap_hidden,
            "hud-menu-settings" => &mut state.settings_open,
            "hud-menu-help" => &mut state.help_open,
            "hud-menu-admin-panel" => {
                toggle_admin();
                state.menu_open = false;
                break;
            }
            _ => continue,
        };
        *open = !*open;
        state.menu_open = false;
        break;
    }
}

pub fn ui_game_menu_system(
    mut egui_context: EguiContexts,
    mut ui_state_windows: ResMut<UiStateWindows>,
    ui_resources: Res<UiResources>,
    mut ui_sound_events: EventWriter<UiSoundEvent>,
    dialog_assets: Res<Assets<Dialog>>,
    config: Res<Config>,
    mut admin: AdminMenu,
    mut rml_ui: Option<ResMut<RmlUiPort>>,
) {
    let ctx = egui_context.ctx_mut();
    consume_hotkeys(ctx, &config.hotkeys, &mut ui_state_windows);

    if let Some(port) = rml_ui.as_deref_mut().filter(|ui| ui.menu.ready) {
        let blocked = port.native_pointer_blocked() || native_modal_open(ctx, &ui_state_windows);
        let clicks = port.menu.take_clicks();
        if !blocked {
            apply_rml_menu_clicks(&mut ui_state_windows, clicks, || admin.toggle_from_menu());
        }
        port.menu.visible = true;
        let staff_label = admin.launcher_label();
        port.menu
            .set_class("rose-hud-menu", "hud-menu-has-staff", staff_label.is_some());
        if let Some(label) = staff_label {
            port.menu.set_text("hud-menu-staff-label", label);
        }
        return;
    }

    let legacy_menu = dialog_assets
        .get(&ui_resources.dialog_game_menu)
        .filter(|_| {
            dialog_assets
                .get(&ui_resources.dialog_player_info)
                .is_some()
        });
    if let Some(dialog) = legacy_menu {
        draw_legacy_menu(
            ctx,
            dialog,
            &mut ui_state_windows,
            &mut ui_sound_events,
            &mut admin,
        );
    } else {
        draw_native_menu(ctx, &mut ui_state_windows, &mut admin);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modern_launcher_only_activates_a_visible_action_and_collapses() {
        let mut state = UiStateWindows::default();
        let mut applied = 0;
        apply_rml_menu_clicks(&mut state, vec!["hud-menu-inventory".into()], || {
            applied += 1
        });
        assert!(!state.inventory_open);
        apply_rml_menu_clicks(&mut state, vec!["hud-menu-toggle".into()], || applied += 1);
        assert!(state.menu_open);
        apply_rml_menu_clicks(
            &mut state,
            vec!["hud-menu-inventory".into(), "hud-menu-admin-panel".into()],
            || applied += 1,
        );
        assert!(!state.menu_open);
        assert!(state.inventory_open);
        assert_eq!(applied, 0);
        state.menu_open = true;
        apply_rml_menu_clicks(&mut state, vec!["hud-menu-admin-panel".into()], || {
            applied += 1
        });
        assert!(!state.menu_open);
        assert_eq!(applied, 1);
    }

    #[test]
    fn menu_shortcuts_use_config_without_a_dialog_and_leave_focused_input_alone() {
        let hotkeys = HotkeysConfig {
            inventory: egui::KeyboardShortcut::new(egui::Modifiers::NONE, egui::Key::V),
            ..Default::default()
        };
        let input = |shortcut: &egui::KeyboardShortcut| egui::RawInput {
            modifiers: shortcut.modifiers,
            events: vec![egui::Event::Key {
                key: shortcut.key,
                modifiers: shortcut.modifiers,
                pressed: true,
                repeat: false,
            }],
            ..Default::default()
        };
        let mut state = UiStateWindows::default();
        let ctx = egui::Context::default();
        let _ = ctx.run(input(&hotkeys.inventory), |ctx| {
            consume_hotkeys(ctx, &hotkeys, &mut state);
            assert!(state.inventory_open);
            assert!(!ctx.input(|input| input.key_pressed(hotkeys.inventory.key)));
        });
        let _ = ctx.run(input(&hotkeys.inventory), |ctx| {
            ctx.memory_mut(|memory| memory.request_focus(egui::Id::new("chat input")));
            consume_hotkeys(ctx, &hotkeys, &mut state);
            assert!(state.inventory_open);
            assert!(ctx.input(|input| input.key_pressed(hotkeys.inventory.key)));
        });
    }
}
