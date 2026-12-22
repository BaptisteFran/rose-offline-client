use std::{
    num::NonZeroU16,
    time::{Duration, Instant},
};

use bevy::{
    ecs::system::ParamSet,
    prelude::{Entity, EventReader, EventWriter, Local, Query, Res, ResMut, With},
};
use bevy_egui::{egui, EguiContexts};
use rose_game_common::{
    components::{ClanMark, Inventory, Level},
    messages::client::ClientMessage,
};

use crate::{
    components::{ClanMembership, PlayerCharacter},
    events::MessageBoxEvent,
    resources::{GameConnection, GameData, UiResources, UiSprite, UiSpriteSheetType},
    ui::{rose_style, UiStateWindows},
};

#[cfg(feature = "rmlui")]
use crate::rmlui::RmlUiPort;

const MIN_LEVEL: u32 = 30;
const CLAN_COST: i64 = 1_000_000;
const BACKGROUNDS: u16 = 17;
const SYMBOLS: u16 = 20;
const CREATE_TIMEOUT: Duration = Duration::from_secs(15);

pub struct UiCreateClanState {
    player: Option<Entity>,
    name: String,
    description: String,
    background: NonZeroU16,
    foreground: NonZeroU16,
    pending: Option<Instant>,
}

impl Default for UiCreateClanState {
    fn default() -> Self {
        Self {
            player: None,
            name: String::new(),
            description: String::new(),
            background: NonZeroU16::MIN,
            foreground: NonZeroU16::MIN,
            pending: None,
        }
    }
}

pub fn ui_create_clan_system(
    mut state: Local<UiCreateClanState>,
    mut windows: ResMut<UiStateWindows>,
    mut egui: EguiContexts,
    ui_resources: Res<UiResources>,
    game_data: Res<GameData>,
    player: Query<(Entity, &Level, &Inventory, Option<&ClanMembership>), With<PlayerCharacter>>,
    mut prompts: ParamSet<(EventReader<MessageBoxEvent>, EventWriter<MessageBoxEvent>)>,
    connection: Option<Res<GameConnection>>,
    #[cfg(feature = "rmlui")] port: Option<Res<RmlUiPort>>,
) {
    let player = player.get_single().ok();
    let player_entity = player.map(|(entity, ..)| entity);
    if state.player != player_entity {
        *state = UiCreateClanState {
            player: player_entity,
            ..Default::default()
        };
    }

    // The existing game connection handler surfaces creation failures as message boxes.
    // The message box system drains them later in UiLast.
    let strings = &game_data.client_strings;
    let creation_errors = [
        strings.clan_create_error,
        strings.clan_create_error_name,
        strings.clan_create_error_permission,
        strings.clan_create_error_condition,
    ];
    for event in prompts.p0().iter() {
        if let MessageBoxEvent::Show {
            message,
            modal: false,
            ok: None,
            cancel: None,
        } = event
        {
            if creation_errors.contains(&message.as_str()) {
                state.pending = None;
            }
        }
    }

    let Some((_, level, inventory, membership)) = player else {
        return;
    };
    if membership.is_some() {
        if state.pending.is_some() || !state.name.is_empty() || !state.description.is_empty() {
            *state = UiCreateClanState {
                player: player_entity,
                ..Default::default()
            };
        }
        return;
    }

    #[cfg(feature = "rmlui")]
    let native_clan_menu = port.is_some_and(|port| port.clan.ready);
    #[cfg(not(feature = "rmlui"))]
    let native_clan_menu = false;
    // The clan system owns the menu and hands off to this editor explicitly when RmlUi is ready.
    let mut open = windows.create_clan_open || (!native_clan_menu && windows.clan_open);
    if !open {
        return;
    }

    let (has_level, has_money) = creation_requirements(level.level, inventory.money.0);
    let connected = connection
        .as_ref()
        .is_some_and(|connection| !connection.client_message_tx.is_closed());
    if state
        .pending
        .is_some_and(|sent| !connected || sent.elapsed() >= CREATE_TIMEOUT)
    {
        state.pending = None;
        show_error(&mut prompts.p1(), "No reply to the clan creation request.");
    }

    let mark = |state: &UiCreateClanState| ClanMark::Premade {
        background: state.background,
        foreground: state.foreground,
    };
    let create = egui::Window::new("Create Clan")
        .frame(rose_style::panel())
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .default_width(345.0)
        .show(egui.ctx_mut(), |ui| {
            ui.horizontal_wrapped(|ui| {
                requirement(ui, has_level, "Level 30");
                requirement(ui, has_money, "1,000,000 Zulie");
            });
            ui.separator();
            let creating = state.pending.is_some();
            ui.add_enabled_ui(!creating, |ui| {
                ui.label("Name");
                ui.add(
                    egui::TextEdit::singleline(&mut state.name)
                        .char_limit(20)
                        .desired_width(f32::INFINITY)
                        .hint_text("4–20 letters, numbers or spaces"),
                );
                ui.label("Description (optional)");
                ui.add(
                    egui::TextEdit::singleline(&mut state.description)
                        .char_limit(120)
                        .desired_width(f32::INFINITY)
                        .hint_text("Clan motto or description"),
                );
                ui.separator();
                ui.label("Emblem");
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        mark_picker(ui, "Background", &mut state.background, BACKGROUNDS);
                        mark_picker(ui, "Symbol", &mut state.foreground, SYMBOLS);
                    });
                    draw_clan_mark(ui, &ui_resources, mark(&state), 32.0);
                });
            });
            ui.separator();
            ui.add_enabled(
                !creating && connected,
                rose_style::button(if creating {
                    "Creating clan…"
                } else {
                    "Create clan"
                }),
            )
            .clicked()
        })
        .and_then(|window| window.inner)
        .unwrap_or(false);
    if !open {
        windows.create_clan_open = false;
        if !native_clan_menu {
            windows.clan_open = false;
        }
    }
    if !create {
        return;
    }

    match validate_creation(
        level.level,
        inventory.money.0,
        &state.name,
        &state.description,
    ) {
        Ok((name, description)) => {
            let message = ClientMessage::ClanCreate {
                name: name.into(),
                description: description.into(),
                mark: mark(&state),
            };
            if connection
                .is_some_and(|connection| connection.client_message_tx.send(message).is_ok())
            {
                state.pending = Some(Instant::now());
            } else {
                show_error(&mut prompts.p1(), "Not connected to the game server.");
            }
        }
        Err(error) => show_error(&mut prompts.p1(), error),
    }
}

fn show_error(prompts: &mut EventWriter<MessageBoxEvent>, message: &str) {
    prompts.send(MessageBoxEvent::Show {
        message: message.into(),
        modal: true,
        ok: None,
        cancel: None,
    });
}

fn requirement(ui: &mut egui::Ui, met: bool, label: &str) {
    let symbol = if met { "✓" } else { "✗" };
    let color = if met {
        egui::Color32::LIGHT_GREEN
    } else {
        ui.visuals().error_fg_color
    };
    ui.colored_label(color, format!("{symbol} {label}"));
}

fn cycle_mark(selected: NonZeroU16, count: u16, delta: i32) -> NonZeroU16 {
    let index = (i32::from(selected.get()) - 1 + delta).rem_euclid(i32::from(count));
    NonZeroU16::new((index + 1) as u16).unwrap()
}

fn mark_picker(ui: &mut egui::Ui, label: &str, selected: &mut NonZeroU16, count: u16) {
    ui.push_id(label, |ui| {
        ui.horizontal(|ui| {
            if ui
                .add(rose_style::button("‹"))
                .on_hover_text(format!("Previous {label}"))
                .clicked()
            {
                *selected = cycle_mark(*selected, count, -1);
            }
            ui.label(format!("{label} {selected}/{count}"));
            if ui
                .add(rose_style::button("›"))
                .on_hover_text(format!("Next {label}"))
                .clicked()
            {
                *selected = cycle_mark(*selected, count, 1);
            }
        });
    });
}

pub(super) fn clan_mark_sprites(resources: &UiResources, mark: ClanMark) -> [Option<UiSprite>; 2] {
    let ClanMark::Premade {
        background,
        foreground,
    } = mark
    else {
        return [None, None];
    };
    // Emblem IDs are one-based; the TSI starts at the same first tile as the web atlas.
    [
        (UiSpriteSheetType::ClanMarkBackground, background),
        (UiSpriteSheetType::ClanMarkForeground, foreground),
    ]
    .map(|(sheet, id)| resources.get_sprite_by_index(sheet, usize::from(id.get() - 1)))
}

pub(super) fn draw_clan_mark(
    ui: &mut egui::Ui,
    resources: &UiResources,
    mark: ClanMark,
    size: f32,
) {
    let (rect, response) = ui.allocate_exact_size(egui::Vec2::splat(size), egui::Sense::hover());
    let sprites = clan_mark_sprites(resources, mark);
    if sprites.iter().any(Option::is_some) {
        for sprite in sprites.into_iter().flatten() {
            sprite.draw_stretched(ui, rect);
        }
    } else {
        ui.painter()
            .rect_filled(rect, 3.0, ui.visuals().widgets.inactive.bg_fill);
        ui.painter().text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            "◆",
            egui::FontId::proportional(size / 2.0),
            ui.visuals().weak_text_color(),
        );
    }
    response.on_hover_text(match mark {
        ClanMark::Premade { .. } => "Clan emblem",
        ClanMark::Custom { .. } => "Custom clan emblem (available on the web client)",
    });
}

pub(super) fn creation_requirements(level: u32, money: i64) -> (bool, bool) {
    (level >= MIN_LEVEL, money >= CLAN_COST)
}

fn validate_creation<'a>(
    level: u32,
    money: i64,
    name: &'a str,
    description: &'a str,
) -> Result<(&'a str, &'a str), &'static str> {
    let name = name.trim();
    let description = description.trim();
    let (has_level, has_money) = creation_requirements(level, money);
    if !has_level {
        return Err("You must be at least level 30 to create a clan.");
    }
    if !has_money {
        return Err("You need 1,000,000 Zulie to create a clan.");
    }
    if !(4..=20).contains(&name.encode_utf16().count()) {
        return Err("Clan name must be between 4 and 20 characters long.");
    }
    if !name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b' ') {
        return Err("Clan name may only contain letters, numbers and spaces.");
    }
    if description.encode_utf16().count() > 120 {
        return Err("Clan description must not exceed 120 characters.");
    }
    if description.contains('\0') {
        return Err("Clan description contains an invalid character.");
    }
    Ok((name, description))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn creation_checks_requirements_and_trims_optional_description() {
        assert_eq!(
            validate_creation(30, CLAN_COST, "  Rose Clan ", "  "),
            Ok(("Rose Clan", ""))
        );
        assert!(validate_creation(29, CLAN_COST, "Rose", "").is_err());
        assert!(validate_creation(30, CLAN_COST - 1, "Rose", "").is_err());
        for name in ["abc", "Clan_Name", "Rosé", "abcdefghijklmnopqrstu"] {
            assert!(validate_creation(30, CLAN_COST, name, "").is_err());
        }
        assert!(validate_creation(30, CLAN_COST, "Rose", &"💮".repeat(60)).is_ok());
        assert!(validate_creation(30, CLAN_COST, "Rose", &"💮".repeat(61)).is_err());
        assert!(validate_creation(30, CLAN_COST, "Rose", "a\0b").is_err());
    }

    #[test]
    fn mark_selectors_wrap_without_using_sprite_zero() {
        for count in [BACKGROUNDS, SYMBOLS] {
            let first = NonZeroU16::MIN;
            let last = cycle_mark(first, count, -1);
            assert_eq!(last.get(), count);
            assert_eq!(cycle_mark(last, count, 1), first);
        }
    }
}
