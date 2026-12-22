use crate::resources::NameTagSettings;
use serde::{Deserialize, Serialize};

#[derive(Deserialize, Serialize, Clone)]
#[serde(default)]
pub struct InterfaceConfig {
    pub targeting: TargetingType,
    pub click_to_move: bool,
    pub wasd_movement: bool,
    pub azerty_movement: bool,
    pub item_names_always_visible: bool,
    pub run_in_background: bool,
    pub quickbar_enabled: bool,
    pub quickbar2_enabled: bool,
    pub quest_tracker_enabled: bool,
    pub chat_enter_mode: bool,
    pub touch_ui_enabled: bool,
    pub ui_theme: UiTheme,
    pub name_tag_settings: NameTagSettings,
    pub party_hp_gauge: bool,
}

impl Default for InterfaceConfig {
    fn default() -> Self {
        Self {
            targeting: TargetingType::SingleClick,
            click_to_move: true,
            wasd_movement: false,
            azerty_movement: false,
            item_names_always_visible: false,
            run_in_background: false,
            quickbar_enabled: true,
            quickbar2_enabled: true,
            quest_tracker_enabled: true,
            chat_enter_mode: false,
            // Native desktop has no browser coarse-pointer default; opt in explicitly.
            touch_ui_enabled: false,
            ui_theme: UiTheme::default(),
            name_tag_settings: NameTagSettings::default(),
            party_hp_gauge: true,
        }
    }
}

#[derive(Debug, Deserialize, Serialize, Copy, Clone, PartialEq, Eq)]
pub enum TargetingType {
    DoubleClick,
    SingleClick,
}

#[derive(Debug, Default, Deserialize, Serialize, Copy, Clone, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum UiTheme {
    Classic,
    #[default]
    Modern,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rosebrowser_interface_defaults_and_existing_targeting_setting() {
        let defaults: InterfaceConfig = toml::from_str("").unwrap();
        assert_eq!(defaults.targeting, TargetingType::SingleClick);
        assert!(defaults.click_to_move);
        assert!(!defaults.wasd_movement);
        assert!(!defaults.azerty_movement);
        assert!(!defaults.item_names_always_visible);

        let mut existing: InterfaceConfig = toml::from_str("targeting = 'DoubleClick'").unwrap();
        assert_eq!(existing.targeting, TargetingType::DoubleClick);
        existing.click_to_move = false;
        existing.wasd_movement = true;
        existing.azerty_movement = true;
        existing.item_names_always_visible = true;

        let saved: InterfaceConfig = toml::from_str(&toml::to_string(&existing).unwrap()).unwrap();
        assert_eq!(saved.targeting, TargetingType::DoubleClick);
        assert!(!saved.click_to_move);
        assert!(saved.wasd_movement && saved.azerty_movement && saved.item_names_always_visible);
    }

    #[test]
    fn gameplay_preferences_default_for_old_configs_and_round_trip() {
        let old: InterfaceConfig = toml::from_str("click_to_move = false").unwrap();
        assert!(!old.run_in_background);
        assert!(old.quickbar_enabled && old.quickbar2_enabled && old.quest_tracker_enabled);
        assert!(!old.chat_enter_mode && !old.touch_ui_enabled);

        let options: InterfaceConfig = toml::from_str(
            "run_in_background = true\n\
             quickbar_enabled = false\n\
             quickbar2_enabled = false\n\
             quest_tracker_enabled = false\n\
             chat_enter_mode = true\n\
             touch_ui_enabled = true",
        )
        .unwrap();
        let saved: InterfaceConfig = toml::from_str(&toml::to_string(&options).unwrap()).unwrap();
        assert!(saved.run_in_background && saved.chat_enter_mode && saved.touch_ui_enabled);
        assert!(
            !saved.quickbar_enabled && !saved.quickbar2_enabled && !saved.quest_tracker_enabled
        );
    }
}
