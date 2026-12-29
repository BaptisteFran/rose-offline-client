use std::path::Path;

use bevy::prelude::{DetectChangesMut, Events, Local, Query, Res, ResMut};
use bevy_egui::{egui, EguiContexts};

use crate::{
    audio::SoundGain,
    components::SoundCategory,
    player_audit::{self, LocalPlayerAction},
    protocol::parse_https_page,
    render::{BloomLevel, CellShadeLevel, RenderScaleLevel, ViewDistanceLevel},
    resources::{Account, TargetingType, UiTheme},
    save_config, Config, GraphicsConfig, GraphicsModeConfig,
};

#[cfg(feature = "rmlui")]
use crate::rmlui::RmlUiPort;

use super::{rose_style, ui_window_system::windowed_fallback, UiStateWindows};

#[derive(Clone, Copy, Default, PartialEq, Eq, Hash, Debug)]
enum Page {
    #[default]
    Gameplay,
    Graphics,
    Sound,
    Account,
    About,
}

const PAGES: &[(Page, &str, &str)] = &[
    (Page::Gameplay, "options-tab-gameplay", "Gameplay"),
    (Page::Graphics, "options-tab-graphics", "Graphics"),
    (Page::Sound, "options-tab-sound", "Sound"),
    (Page::Account, "options-tab-account", "Account"),
    (Page::About, "options-tab-about", "About"),
];

#[derive(Default)]
pub struct UiStateSettings {
    page: Page,
    last_windowed_size: Option<(f32, f32)>,
}

impl UiStateSettings {
    fn set_fullscreen(&mut self, graphics: &mut GraphicsConfig, fullscreen: bool) {
        if fullscreen {
            if let GraphicsModeConfig::Window { width, height } = graphics.mode {
                self.last_windowed_size = Some((width, height));
                graphics.mode = GraphicsModeConfig::Fullscreen;
            }
        } else if graphics.mode == GraphicsModeConfig::Fullscreen {
            let (width, height) = self.last_windowed_size.unwrap_or_else(|| {
                let (w, h) = windowed_fallback(&graphics.resolutions);
                (w as f32, h as f32)
            });
            graphics.mode = GraphicsModeConfig::Window { width, height };
        }
    }
}

// Both frontends use the same labels, presets and write path.
trait OptionsForm {
    fn checkbox(&mut self, id: &str, label: &str, value: &mut bool, enabled: bool) -> bool;
    fn select(
        &mut self,
        id: &str,
        label: &str,
        choices: &[&str],
        selected: usize,
        enabled: bool,
    ) -> Option<usize>;
    fn slider(&mut self, id: &str, label: &str, value: &mut u8) -> bool;
    fn hint(&mut self, text: &str);
    fn detail(&mut self, id: &str, label: &str, text: &str);
    fn button(&mut self, id: &str, label: &str) -> bool;
}

fn choose<T: Copy + PartialEq>(
    form: &mut impl OptionsForm,
    id: &str,
    label: &str,
    choices: &[(T, &str)],
    value: &mut T,
    enabled: bool,
) -> bool {
    let selected = choices
        .iter()
        .position(|(option, _)| option == value)
        .unwrap_or(0);
    let labels: Vec<_> = choices.iter().map(|(_, label)| *label).collect();
    if let Some((option, _)) = form
        .select(id, label, &labels, selected, enabled)
        .and_then(|index| choices.get(index))
        .filter(|(option, _)| enabled && option != value)
    {
        *value = *option;
        true
    } else {
        false
    }
}

fn gameplay(form: &mut impl OptionsForm, config: &mut Config) -> bool {
    let preferences = &mut config.interface;
    let mut changed = form.checkbox(
        "item-names",
        "Always show item names",
        &mut preferences.item_names_always_visible,
        true,
    );
    form.hint("Shortcut: AltGr (Windows) / Option (Mac)");
    for (id, label, value) in [
        (
            "background",
            "Keep game running in background",
            &mut preferences.run_in_background,
        ),
        (
            "quickbar",
            "Show quickbar (1-0, -, =)",
            &mut preferences.quickbar_enabled,
        ),
        (
            "quickbar2",
            "Show second quickbar (F1-F12)",
            &mut preferences.quickbar2_enabled,
        ),
        (
            "quest-tracker",
            "Show quest tracker",
            &mut preferences.quest_tracker_enabled,
        ),
        (
            "chat-enter",
            "Chat: Enter only opens/closes input (Enter Mode)",
            &mut preferences.chat_enter_mode,
        ),
        (
            "click-move",
            "Move character on click",
            &mut preferences.click_to_move,
        ),
    ] {
        changed |= form.checkbox(id, label, value, true);
    }
    let mut single_click = preferences.targeting == TargetingType::SingleClick;
    if form.checkbox(
        "one-click",
        "1 click = target + attack",
        &mut single_click,
        true,
    ) {
        preferences.targeting = if single_click {
            TargetingType::SingleClick
        } else {
            TargetingType::DoubleClick
        };
        changed = true;
    }
    form.hint("Unchecked: the 1st click targets, the 2nd attacks (or talks to an NPC). Ctrl+click (Cmd+click on Mac) only targets; Esc drops the target.");
    changed |= form.checkbox(
        "wasd",
        "Move character with WASD",
        &mut preferences.wasd_movement,
        true,
    );
    changed |= form.checkbox(
        "touch",
        "Use touch controls (virtual stick)",
        &mut preferences.touch_ui_enabled,
        true,
    );
    changed
        | choose(
            form,
            "theme",
            "UI theme",
            &[(UiTheme::Classic, "Classic"), (UiTheme::Modern, "Modern")],
            &mut preferences.ui_theme,
            true,
        )
}

fn graphics(
    form: &mut impl OptionsForm,
    state: &mut UiStateSettings,
    graphics: &mut GraphicsConfig,
) -> bool {
    let mut changed = choose(
        form,
        "quality",
        "Render quality",
        &[
            (RenderScaleLevel::Low, "Low (0.75x)"),
            (RenderScaleLevel::Native, "Native (1x)"),
            (RenderScaleLevel::Auto, "Auto (match display)"),
            (RenderScaleLevel::High, "High (1.5x)"),
            (RenderScaleLevel::Max, "Max (2x)"),
        ],
        &mut graphics.options.render_scale_level,
        true,
    );

    let mut fullscreen = graphics.mode == GraphicsModeConfig::Fullscreen;
    if choose(
        form,
        "screen",
        "Screen mode",
        &[(false, "Windowed"), (true, "Fullscreen")],
        &mut fullscreen,
        true,
    ) {
        state.set_fullscreen(graphics, fullscreen);
        changed = true;
    }
    if let GraphicsModeConfig::Window { width, height } = graphics.mode {
        let mut sizes: Vec<_> = graphics
            .resolutions
            .iter()
            .map(|&(w, h)| (w as f32, h as f32))
            .collect();
        let current = (width, height);
        let selected = sizes
            .iter()
            .position(|&size| size == current)
            .unwrap_or_else(|| {
                sizes.push(current);
                sizes.len() - 1
            });
        let labels: Vec<_> = sizes
            .iter()
            .map(|(w, h)| format!("{w:.0} × {h:.0}"))
            .collect();
        let labels: Vec<_> = labels.iter().map(String::as_str).collect();
        if let Some((width, height)) = form
            .select("resolution", "Resolution", &labels, selected, true)
            .and_then(|index| sizes.get(index).copied())
            .filter(|&size| size != current)
        {
            graphics.mode = GraphicsModeConfig::Window { width, height };
            changed = true;
        }
    } else {
        form.select("resolution", "Resolution", &["Display size"], 0, false);
    }
    form.hint(
        "Window size in logical pixels (points on Retina). Fullscreen uses the display size.",
    );

    let options = &mut graphics.options;
    changed |= form.checkbox(
        "bloom",
        "Bloom (glow effect)",
        &mut options.bloom_enabled,
        true,
    );
    changed |= form.checkbox(
        "cel-shading",
        "Cel shading (cartoon outlines)",
        &mut options.cell_shade_enabled,
        true,
    );
    changed |= form.checkbox(
        "antialias",
        "Anti-aliasing (smooth edges)",
        &mut options.antialias_enabled,
        true,
    );
    changed |= form.checkbox(
        "weather",
        "Immersive weather",
        &mut graphics.immersive_weather_enabled,
        true,
    );
    changed |= form.checkbox(
        "lightning",
        "Lightning flashes",
        &mut graphics.weather_lightning_enabled,
        graphics.immersive_weather_enabled,
    );
    form.hint("Weather in supported outdoor zones. Flashes require immersive weather and a separate opt-in.");
    changed |= choose(
        form,
        "bloom-level",
        "Bloom intensity",
        &[
            (BloomLevel::Subtle, "Subtle"),
            (BloomLevel::Normal, "Normal"),
            (BloomLevel::Strong, "Strong"),
            (BloomLevel::Intense, "Intense"),
        ],
        &mut options.bloom_level,
        options.bloom_enabled,
    );
    changed |= choose(
        form,
        "view-distance",
        "View distance",
        &[
            (ViewDistanceLevel::Low, "Low"),
            (ViewDistanceLevel::Medium, "Medium"),
            (ViewDistanceLevel::High, "High"),
            (ViewDistanceLevel::Ultra, "Ultra"),
        ],
        &mut options.view_distance_level,
        true,
    );
    changed
        | choose(
            form,
            "cel-style",
            "Cel shading style",
            &[
                (CellShadeLevel::Soft, "Soft"),
                (CellShadeLevel::Toon, "Toon"),
                (CellShadeLevel::Anime, "Anime"),
            ],
            &mut options.cell_shade_level,
            options.cell_shade_enabled,
        )
}

fn sound(form: &mut impl OptionsForm, config: &mut Config) -> bool {
    let sound = &mut config.sound;
    let mut changed = form.checkbox("sound-enabled", "Sound Enabled", &mut sound.enabled, true);
    let volume = &mut sound.volume;
    for (id, label, gain) in [
        ("volume-master", "Master Volume", &mut volume.global),
        (
            "volume-music",
            "Background Music",
            &mut volume.background_music,
        ),
        (
            "volume-footsteps",
            "Player Footsteps",
            &mut volume.player_footstep,
        ),
        (
            "volume-other-steps",
            "Other Footsteps",
            &mut volume.other_footstep,
        ),
        ("volume-combat", "Player Combat", &mut volume.player_combat),
        (
            "volume-other-combat",
            "Other Combat",
            &mut volume.other_combat,
        ),
        (
            "volume-ambient",
            "Ambient & NPC Sounds",
            &mut volume.npc_sounds,
        ),
        ("volume-ui", "UI Sounds", &mut volume.ui_sounds),
    ] {
        let mut percent = (gain.clamp(0.0, 1.0) * 100.0).round() as u8;
        if form.slider(id, label, &mut percent) {
            *gain = f32::from(percent) / 100.0;
            changed = true;
        }
    }
    changed
}

fn draw_page(
    ctx: &egui::Context,
    form: &mut impl OptionsForm,
    state: &mut UiStateSettings,
    config: &mut Config,
    account_name: Option<&str>,
    website: Option<&url::Url>,
) -> bool {
    match state.page {
        Page::Gameplay => gameplay(form, config),
        Page::Graphics => graphics(form, state, &mut config.graphics),
        Page::Sound => sound(form, config),
        Page::Account => {
            form.detail("account", "Account", account_name.unwrap_or("—"));
            if account_name.is_some() {
                form.hint("The native client uses a registered account. Guest registration is available in RoseBrowser.");
            } else {
                form.hint("Log in to a character to view your account.");
            }
            if let Some(website) = website {
                if form.button("account-link", "Create or recover an account") {
                    ctx.output_mut(|output| output.open_url(website.as_str()));
                }
            }
            false
        }
        Page::About => {
            form.detail(
                "version",
                "Native client version",
                env!("CARGO_PKG_VERSION"),
            );
            form.detail("protocol", "Game protocol", &config.game.network_version);
            form.hint("This build uses local game files. There is no browser cache to clear.");
            false
        }
    }
}

#[cfg(feature = "rmlui")]
mod rml;
#[cfg(feature = "rmlui")]
pub(crate) use rml::draw_rml_options;

impl OptionsForm for egui::Ui {
    fn checkbox(&mut self, _id: &str, label: &str, value: &mut bool, enabled: bool) -> bool {
        self.add_enabled(enabled, egui::Checkbox::new(value, label))
            .changed()
    }

    fn select(
        &mut self,
        id: &str,
        label: &str,
        choices: &[&str],
        selected: usize,
        enabled: bool,
    ) -> Option<usize> {
        let mut index = selected;
        self.label(label);
        self.add_enabled_ui(enabled, |ui| {
            egui::ComboBox::from_id_source(id)
                .width(ui.available_width())
                .selected_text(choices[selected])
                .show_ui(ui, |ui| {
                    for (n, &choice) in choices.iter().enumerate() {
                        ui.selectable_value(&mut index, n, choice);
                    }
                });
        });
        (index != selected).then_some(index)
    }

    fn slider(&mut self, _id: &str, label: &str, value: &mut u8) -> bool {
        self.label(label);
        self.add(
            egui::Slider::new(value, 0..=100)
                .suffix("%")
                .clamp_to_range(true),
        )
        .changed()
    }

    fn hint(&mut self, text: &str) {
        self.label(egui::RichText::new(text).small().weak());
    }

    fn detail(&mut self, _id: &str, label: &str, text: &str) {
        self.horizontal_wrapped(|ui| {
            ui.label(label);
            ui.strong(text);
        });
    }

    fn button(&mut self, _id: &str, label: &str) -> bool {
        self.add(rose_style::button(label)).clicked()
    }
}

fn draw_egui_options(
    ctx: &egui::Context,
    state: &mut UiStateSettings,
    open: &mut bool,
    config: &mut Config,
    account_name: Option<&str>,
    website: Option<&url::Url>,
) -> bool {
    let size = (ctx.screen_rect().size() - egui::vec2(36.0, 64.0))
        .clamp(egui::vec2(1.0, 1.0), egui::vec2(610.0, 565.0));
    let mut frame = rose_style::panel();
    if config.interface.ui_theme == UiTheme::Modern {
        frame.fill = egui::Color32::from_rgb(15, 54, 59);
        frame.stroke = egui::Stroke::new(1.0_f32, egui::Color32::from_rgb(155, 145, 110));
    }
    egui::Window::new("Options")
        .frame(frame)
        .open(open)
        .default_pos(ctx.screen_rect().center() - size * 0.5)
        .collapsible(false)
        .resizable(false)
        .show(ctx, |ui| {
            ui.set_width(size.x);
            ui.horizontal_wrapped(|ui| {
                for &(page, _, label) in PAGES {
                    ui.selectable_value(&mut state.page, page, label);
                }
            });
            ui.separator();
            egui::ScrollArea::vertical()
                .id_source(state.page)
                .max_height(size.y)
                .auto_shrink([false; 2])
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 7.0;
                    ui.spacing_mut().slider_width = (ui.available_width() - 52.0).max(64.0);
                    draw_page(ctx, ui, state, config, account_name, website)
                })
                .inner
        })
        .and_then(|response| response.inner)
        .unwrap_or(false)
}

pub fn ui_settings_system(
    mut egui: EguiContexts,
    mut windows: ResMut<UiStateWindows>,
    mut state: Local<UiStateSettings>,
    mut config: ResMut<Config>,
    account: Option<Res<Account>>,
    mut active_sounds: Query<(&SoundCategory, &mut SoundGain)>,
    mut audit: Option<ResMut<Events<LocalPlayerAction>>>,
    #[cfg(feature = "rmlui")] mut port: Option<ResMut<RmlUiPort>>,
) {
    let ctx = egui.ctx_mut();
    let account_name = account.as_ref().map(|account| account.username.as_str());
    let website = windows
        .settings_open
        .then(|| {
            config
                .server
                .web_login_url
                .as_deref()
                .and_then(parse_https_page)
        })
        .flatten();
    let prefs = config.bypass_change_detection();
    #[cfg(feature = "rmlui")]
    let rml_changed = port
        .as_deref_mut()
        .filter(|port| port.settings.ready)
        .map(|port| {
            draw_rml_options(
                ctx,
                &mut port.settings,
                &mut state,
                &mut windows,
                prefs,
                account_name,
                website.as_ref(),
            )
        });
    #[cfg(not(feature = "rmlui"))]
    let rml_changed = None;

    let changed = rml_changed.unwrap_or_else(|| {
        if !windows.settings_open {
            return false;
        }
        windows.menu_open = false;
        draw_egui_options(
            ctx,
            &mut state,
            &mut windows.settings_open,
            prefs,
            account_name,
            website.as_ref(),
        )
    });

    if changed {
        player_audit::record(
            &mut audit,
            match state.page {
                Page::Gameplay => "settings.change.gameplay",
                Page::Graphics => "settings.change.graphics",
                Page::Sound => "settings.change.sound",
                Page::Account => "settings.change.account",
                Page::About => "settings.change.about",
            },
        );
        config.set_changed();
        if state.page == Page::Sound {
            for (category, mut gain) in &mut active_sounds {
                gain.set_if_neq(config.sound.gain(*category));
            }
        }
        save_config(&config, Path::new(&config.filesystem.config_path));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resuming_windowed_restores_the_selected_resolution() {
        let mut graphics = GraphicsConfig::default();
        let saved = GraphicsModeConfig::Window {
            width: 1440.0,
            height: 900.0,
        };
        graphics.mode = saved.clone();
        let mut state = UiStateSettings::default();
        state.set_fullscreen(&mut graphics, true);
        assert!(graphics.mode == GraphicsModeConfig::Fullscreen);
        state.set_fullscreen(&mut graphics, false);
        assert!(graphics.mode == saved);
    }

    #[test]
    fn first_windowed_switch_uses_an_available_resolution() {
        let mut graphics = GraphicsConfig {
            mode: GraphicsModeConfig::Fullscreen,
            resolutions: vec![(640, 480), (1440, 900), (3840, 2160)],
            ..Default::default()
        };
        UiStateSettings::default().set_fullscreen(&mut graphics, false);
        assert!(
            graphics.mode
                == GraphicsModeConfig::Window {
                    width: 1440.0,
                    height: 900.0
                }
        );
    }

    #[test]
    fn config_round_trip_keeps_native_mode_and_new_options_without_saving_password() {
        let mut config: Config = toml::from_str("[graphics.mode]\ntype = 'window'\nwidth = 1600\nheight = 900\n[account]\nusername = 'player'\npassword = 'secret'").unwrap();
        assert_eq!(config.interface.ui_theme, UiTheme::Modern);
        assert!(!config.graphics.immersive_weather_enabled);
        assert!(!config.graphics.weather_lightning_enabled);
        config.interface.ui_theme = UiTheme::Classic;
        config.graphics.options.render_scale_level = RenderScaleLevel::High;
        config.graphics.immersive_weather_enabled = true;
        config.sound.volume.ui_sounds = 0.25;
        let serialized = toml::to_string(&config).unwrap();
        assert!(!serialized.contains("secret"));
        let restored: Config = toml::from_str(&serialized).unwrap();
        assert!(restored.graphics.mode == config.graphics.mode);
        assert_eq!(restored.interface.ui_theme, UiTheme::Classic);
        assert_eq!(
            restored.graphics.options.render_scale_level,
            RenderScaleLevel::High
        );
        assert!(restored.graphics.immersive_weather_enabled);
        assert_eq!(restored.sound.volume.ui_sounds, 0.25);
    }
}
