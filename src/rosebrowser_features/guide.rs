//! Native Help, Arua’s Fairy Tutorials, and the announcement overlay.

mod announcement_style;
mod catalog;
#[cfg(feature = "rmlui")]
mod help_rml;
mod observations;
mod progress;
mod storage;
mod tutorial;

#[cfg(feature = "packed-assets")]
pub(crate) use catalog::init_packed_assets;
pub(crate) use observations::TutorialUiState;

use std::{
    fs, io,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use anyhow::Context;
use bevy::prelude::{
    in_state, App, Assets, DetectChanges, EventReader, EventWriter, IntoSystemConfigs, Local, Res,
    ResMut, State, Update,
};
use bevy_egui::{egui, EguiContexts};
use rose_game_common::messages::{dungeon::DungeonServerMessage, server::ServerMessage};
use rose_network_common::Packet;
use rose_network_irose::game_server_packets::{PacketServerGoddessMode, ServerPackets};
use serde_json::Value;

use super::RoseBrowserEvent;
use crate::{
    asset_source::AssetDirectory,
    events::ChatboxEvent,
    resources::{AppState, GameConnection, GameData, TargetingType, UiResources},
    ui::{rose_style, ui_game_menu_system, widgets::Dialog, UiSoundEvent, UiStateWindows},
    Config, UiSystemSets,
};

#[cfg(feature = "rmlui")]
use crate::{
    rmlui::RmlUiPort,
    ui::{native_ui_blocks_rml_pointer, UiStateDragAndDrop},
};

const BANNER_DURATION: Duration = Duration::from_secs(8);
const BANNER_SOUND: &str = "SOUND/AVATA/QUEST_S.WAV";
const TIP_SENDER: &str = "Tip";

pub(super) fn decode_server(packet: &Packet) -> anyhow::Result<Option<ServerMessage>> {
    if packet.command != ServerPackets::GoddessMode as u16 {
        return Ok(None);
    }
    let PacketServerGoddessMode { entity_id, active } = packet.try_into()?;
    Ok(Some(ServerMessage::GoddessMode { entity_id, active }))
}

/// Install from the native feature plugin; the event streams are already registered.
pub(super) fn install(app: &mut App) {
    app.add_systems(
        Update,
        (help_window.after(ui_game_menu_system), announce_banner)
            .run_if(in_state(AppState::Game))
            .in_set(UiSystemSets::Ui),
    );
    tutorial::install(app);
}

struct TipGroup {
    name: String,
    tips: Vec<String>,
}

fn parse_tips(json: &str) -> serde_json::Result<Vec<TipGroup>> {
    let file: Value = serde_json::from_str(json)?;
    let mut groups: Vec<TipGroup> = Vec::new();
    let Some(tips) = file.get("tips").and_then(Value::as_array) else {
        return Ok(groups);
    };
    for tip in tips {
        let Some(text) = tip
            .get("text")
            .and_then(Value::as_str)
            .filter(|text| !text.trim().is_empty())
        else {
            continue;
        };
        let category = tip
            .get("category")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .unwrap_or("General");
        if let Some(group) = groups.iter_mut().find(|group| group.name == category) {
            group.tips.push(text.to_owned());
        } else {
            groups.push(TipGroup {
                name: category.to_owned(),
                tips: vec![text.to_owned()],
            });
        }
    }
    Ok(groups)
}

fn checkout_tips_path(shared_catalogs: &Path) -> Option<PathBuf> {
    // shared_catalogs normally points to <checkout>/rose-data-json/content.
    Some(shared_catalogs.parent()?.parent()?.join("tips.json"))
}

fn read_tips(paths: impl IntoIterator<Item = PathBuf>) -> anyhow::Result<Vec<TipGroup>> {
    for path in paths {
        match fs::read_to_string(&path) {
            Ok(json) => {
                return parse_tips(&json).with_context(|| format!("parsing {}", path.display()))
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error).with_context(|| format!("reading {}", path.display())),
        }
    }
    Ok(Vec::new())
}

fn read_packed_tips(assets: AssetDirectory<'_>) -> anyhow::Result<Vec<TipGroup>> {
    const FILE: &str = "tips.json";
    let Some(bytes) = assets.read_optional(FILE)? else {
        return Ok(Vec::new());
    };
    let source = std::str::from_utf8(&bytes)
        .with_context(|| format!("reading {}", assets.describe(FILE)))?;
    parse_tips(source).with_context(|| format!("parsing {}", assets.describe(FILE)))
}

fn load_tips(assets: AssetDirectory<'_>) -> Vec<TipGroup> {
    match assets {
        AssetDirectory::Loose(shared_catalogs) => {
            let resolved = shared_catalogs.canonicalize().ok();
            let checkout = checkout_tips_path(resolved.as_deref().unwrap_or(shared_catalogs));
            read_tips(checkout.into_iter().chain([
                PathBuf::from("../rose-offline/tips.json"),
                PathBuf::from("rose-offline/tips.json"),
            ]))
        }
        AssetDirectory::Packed(..) => read_packed_tips(assets),
    }
    .unwrap_or_else(|error| {
        log::warn!("Could not load game tips: {error:#}");
        Vec::new()
    })
}

#[derive(Default)]
struct HelpState {
    groups: Option<Vec<TipGroup>>,
    selected: (usize, usize),
    show_controls: bool,
}

fn help_window(
    mut egui: EguiContexts,
    mut windows: ResMut<UiStateWindows>,
    config: Res<Config>,
    mut state: Local<HelpState>,
    mut tutorials: ResMut<tutorial::Tutorials>,
    ui_resources: Option<Res<UiResources>>,
    dialogs: Option<Res<Assets<Dialog>>>,
    #[cfg(feature = "rmlui")] mut rml: Option<ResMut<RmlUiPort>>,
    #[cfg(feature = "rmlui")] dnd: Option<Res<UiStateDragAndDrop>>,
) {
    #[cfg(feature = "rmlui")]
    if let Some(port) = rml.as_deref_mut().filter(|port| port.help.ready) {
        let ctx = egui.ctx_mut();
        let blocked = port.native_pointer_blocked()
            || port.message_box.visible
            || port.system_menu.visible
            || windows.settings_open
            || windows.exit_open
            || !ctx.input(|input| input.raw.focused)
            || dnd.as_deref().is_some_and(|dnd| {
                dnd.dragged_item.is_some() || native_ui_blocks_rml_pointer(ctx, &windows, dnd, port)
            });
        let menu_open = windows.menu_open;
        if help_rml::present(
            &mut port.help,
            &mut windows.help_open,
            &mut state,
            &config,
            ctx,
            menu_open,
            blocked,
        ) {
            tutorials.request_catalog();
        }
        return;
    }

    // The sprite-based game menu has no Help entry; keep it reachable beside
    // that HUD as well as through the native menu's existing Help button.
    if let Some(player_info) =
        ui_resources
            .as_deref()
            .zip(dialogs.as_deref())
            .and_then(|(ui, dialogs)| {
                dialogs.get(&ui.dialog_game_menu)?;
                dialogs.get(&ui.dialog_player_info)
            })
    {
        let clicked = egui::Area::new("rose_legacy_help_entry")
            .anchor(egui::Align2::LEFT_TOP, [6.0, player_info.height + 6.0])
            .movable(false)
            .show(egui.ctx_mut(), |ui| {
                ui.add(rose_style::button("Help")).clicked()
            })
            .inner;
        if clicked {
            windows.help_open = !windows.help_open;
        }
    }
    if !windows.help_open {
        return;
    }
    let HelpState {
        groups,
        selected,
        show_controls,
    } = &mut *state;
    let groups = groups.get_or_insert_with(|| load_tips(config.filesystem.shared_assets()));
    let ctx = egui.ctx_mut();
    let mut open_tutorials = false;
    egui::Window::new("Help")
        .frame(rose_style::panel())
        .default_size([560.0, 400.0])
        .default_pos(ctx.screen_rect().center() - egui::vec2(280.0, 200.0))
        .min_width(460.0)
        .min_height(300.0)
        .collapsible(false)
        .open(&mut windows.help_open)
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.selectable_value(show_controls, false, "Tips");
                ui.selectable_value(show_controls, true, "Controls");
                open_tutorials = ui.add(rose_style::button("Fairy Tutorials")).clicked();
            });
            ui.separator();
            if *show_controls {
                egui::ScrollArea::vertical()
                    .id_source("help_controls")
                    .auto_shrink([false, false])
                    .show(ui, |ui| show_native_controls(ui, &config));
            } else {
                show_tips(ui, groups, selected);
            }
        });
    if open_tutorials {
        windows.help_open = false;
        windows.menu_open = false;
        tutorials.request_catalog();
    }
}

fn show_tips(ui: &mut egui::Ui, groups: &[TipGroup], selected: &mut (usize, usize)) {
    if groups.is_empty() {
        ui.label("No tips available");
        return;
    }
    let count = groups.iter().map(|group| group.tips.len()).sum::<usize>();
    ui.label(format!("{count} tips"));
    ui.columns(2, |columns| {
        egui::ScrollArea::vertical()
            .id_source("help_tip_list")
            .auto_shrink([false, false])
            .show(&mut columns[0], |ui| {
                for (group_index, group) in groups.iter().enumerate() {
                    ui.strong(&group.name);
                    for (tip_index, tip) in group.tips.iter().enumerate() {
                        ui.selectable_value(selected, (group_index, tip_index), tip);
                    }
                    ui.add_space(6.0);
                }
            });
        let (group, tip) = *selected;
        let group = &groups[group];
        egui::ScrollArea::vertical()
            .id_source(("help_tip_detail", *selected))
            .auto_shrink([false, false])
            .show(&mut columns[1], |ui| {
                ui.heading(&group.name);
                ui.label(&group.tips[tip]);
            });
    });
}

fn show_native_controls(ui: &mut egui::Ui, config: &Config) {
    for (index, (heading, lines)) in native_controls(ui.ctx(), config).into_iter().enumerate() {
        if index != 0 {
            ui.separator();
        }
        ui.heading(heading);
        for line in lines {
            ui.label(line);
        }
    }
}

fn native_controls(ctx: &egui::Context, config: &Config) -> [(&'static str, Vec<String>); 3] {
    let interface = &config.interface;
    let movement = [
        if interface.click_to_move {
            "Left-click the ground to move."
        } else {
            "Click-to-move is disabled in Settings."
        },
        match (interface.wasd_movement, interface.azerty_movement) {
            (true, true) => "ZQSD: move relative to the camera.",
            (true, false) => "WASD: move relative to the camera.",
            (false, _) => "Enable keyboard movement (WASD or ZQSD) in Settings.",
        },
        "Tab: switch between walking and running.",
        "Right-drag or arrow keys: rotate the camera. Mouse wheel: zoom.",
    ];
    let targeting = [
        match interface.targeting {
            TargetingType::SingleClick => "Click a target to select and act on it.",
            TargetingType::DoubleClick => "Click once to select, then click again to act.",
        },
        "Ctrl-click (Cmd-click on macOS): select without acting.",
        "T: cycle nearby monsters in front. Ctrl+Space: select yourself.",
        "Ground skills: left-click to confirm; right-click or Esc to cancel.",
    ];
    let keys = &config.hotkeys;
    let shortcuts = [
        ("Character", keys.character),
        ("Inventory", keys.inventory),
        ("Inventory (alternate)", keys.inventory_alt),
        ("Skills", keys.skills),
        ("Quests", keys.quests),
        ("Clan", keys.clan),
        ("Friends", keys.friends),
        ("Minimap", keys.minimap),
        ("Pet", keys.pet),
        ("Settings", keys.settings),
        ("System Menu", keys.exit),
    ];
    [
        (
            "Movement and camera",
            movement.into_iter().map(str::to_owned).collect(),
        ),
        (
            "Targeting",
            targeting.into_iter().map(str::to_owned).collect(),
        ),
        (
            "Shortcuts",
            [
                "Enter: open or send chat.",
                "Tap Alt (Option on macOS) to show item names; tap Ctrl to hide them.",
                "Quickbar 1: 1–0, -, =. Quickbar 2: F1–F12.",
            ]
            .into_iter()
            .map(str::to_owned)
            .chain(
                shortcuts.into_iter().map(|(label, shortcut)| {
                    format!("{label}: {}", ctx.format_shortcut(&shortcut))
                }),
            )
            .collect(),
        ),
    ]
}

#[derive(Default)]
struct Announcements {
    in_instance: bool,
    active: Option<Banner>,
}

struct Banner {
    text: String,
    is_tip: bool,
    deadline: Instant,
}

impl Announcements {
    fn dungeon_update(&mut self, message: &DungeonServerMessage) {
        match message {
            DungeonServerMessage::State { .. } => {
                self.in_instance = true;
                if self.active.as_ref().is_some_and(|banner| banner.is_tip) {
                    self.active = None;
                }
            }
            DungeonServerMessage::Left => self.in_instance = false,
            _ => {}
        }
    }

    fn receive(&mut self, event: &ChatboxEvent, now: Instant) -> bool {
        let ChatboxEvent::Announce(sender, text) = event else {
            return false;
        };
        let is_tip = sender.as_deref() == Some(TIP_SENDER);
        if is_tip && self.in_instance {
            return false;
        }
        let text = match sender.as_deref().filter(|name| !name.is_empty()) {
            Some(sender) => format!("{sender} : {text}"),
            None => text.clone(),
        };
        self.active = Some(Banner {
            text,
            is_tip,
            deadline: now + BANNER_DURATION,
        });
        true
    }

    fn visible(&mut self, now: Instant) -> Option<&Banner> {
        if self
            .active
            .as_ref()
            .is_some_and(|banner| now >= banner.deadline)
        {
            self.active = None;
        }
        self.active.as_ref()
    }
}

fn announce_banner(
    mut egui: EguiContexts,
    app_state: Res<State<AppState>>,
    config: Res<Config>,
    connection: Option<Res<GameConnection>>,
    mut state: Local<Announcements>,
    mut dungeon_events: EventReader<RoseBrowserEvent>,
    mut chat: EventReader<ChatboxEvent>,
    mut sounds: EventWriter<UiSoundEvent>,
    game_data: Option<Res<GameData>>,
) {
    let Some(connection) =
        connection.filter(|connection| !connection.client_message_tx.is_closed())
    else {
        *state = Announcements::default();
        dungeon_events.clear();
        chat.clear(); // Only advances this reader, not the chatbox's reader.
        return;
    };
    if app_state.is_changed() || connection.is_changed() {
        *state = Announcements::default();
    }
    // State/Left also cover trials, which need not have an active map layout.
    for RoseBrowserEvent(message) in dungeon_events.iter() {
        if let ServerMessage::Dungeon(message) = message {
            state.dungeon_update(message);
        }
    }

    let now = Instant::now();
    let mut announced = false;
    for event in chat.iter() {
        announced |= state.receive(event, now);
    }
    if announced {
        if let Some(sound) = game_data.as_ref().and_then(|data| {
            data.sounds
                .iter()
                .find(|sound| sound.path.path() == Path::new(BANNER_SOUND))
        }) {
            sounds.send(UiSoundEvent::new(sound.id));
        }
    }
    if let Some(banner) = state.visible(now) {
        announcement_style::paint(egui.ctx_mut(), config.interface.ui_theme, &banner.text);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_valid_tips_in_file_order_and_defaults_to_general() {
        let groups = parse_tips(
            r#"{"interval_seconds": 600, "tips": [
                {"category":" Combat ", "text":"first"},
                {"text":"uncategorized"},
                {"category":"Items", "text":"items"},
                {"category":"Combat", "text":"second"},
                {"category":" ", "text":" spaced text "},
                {"category":"Empty", "text":"   "},
                {"text":42}, {}, null
            ]}"#,
        )
        .unwrap();
        assert_eq!(
            groups.iter().map(|g| g.name.as_str()).collect::<Vec<_>>(),
            ["Combat", "General", "Items"]
        );
        assert_eq!(groups[0].tips, ["first", "second"]);
        assert_eq!(groups[1].tips, ["uncategorized", " spaced text "]);
        assert!(parse_tips("{}").unwrap().is_empty());
        assert!(parse_tips("{").is_err());
    }

    #[test]
    fn reads_neighbor_catalog_and_tolerates_missing_file() {
        let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
        let shared_catalogs = manifest_dir.join(Config::default().filesystem.shared_catalogs);
        let catalog = checkout_tips_path(&shared_catalogs).unwrap();
        assert_eq!(catalog, manifest_dir.join("../rose-offline/tips.json"));
        let missing = manifest_dir.join("missing_guide_test_checkout/tips.json");
        assert!(read_tips([missing.clone()]).unwrap().is_empty());
        assert!(!read_tips([missing, catalog]).unwrap().is_empty());
        assert!(!load_tips(AssetDirectory::Loose(&shared_catalogs)).is_empty());
    }

    #[test]
    fn reads_optional_tips_only_from_the_pack_in_packed_mode() {
        use crate::{asset_source::SHARED_CATALOGS_PREFIX, rosebrowser_features::test_pack};

        let empty = test_pack::vfs(&[]);
        assert!(load_tips(AssetDirectory::Packed(&empty, SHARED_CATALOGS_PREFIX)).is_empty());
        let vfs = test_pack::vfs(&[(
            "ROSEPORTAL/CATALOGS/SHARED/tips.json",
            br#"{"tips":[{"text":"Packed tip"}]}"#,
        )]);
        let groups = load_tips(AssetDirectory::Packed(&vfs, SHARED_CATALOGS_PREFIX));
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].name, "General");
        assert_eq!(groups[0].tips, ["Packed tip"]);
    }

    fn announcement(sender: &str, text: &str) -> ChatboxEvent {
        ChatboxEvent::from_server_announcement(Some(sender.into()), text.into())
    }

    #[test]
    fn newer_announcement_restarts_the_eight_second_banner() {
        let mut state = Announcements::default();
        let start = Instant::now();
        assert!(state.receive(&announcement("Tip", "First"), start));
        assert_eq!(state.visible(start).unwrap().text, "Tip : First");

        let next = start + Duration::from_secs(2);
        assert!(state.receive(&announcement("System", "[Event] Second"), next));
        assert!(!state.receive(&ChatboxEvent::System("Chat only".into()), next));
        assert_eq!(
            state.visible(start + Duration::from_secs(8)).unwrap().text,
            "System : [Event] Second"
        );
        assert!(state.visible(next + Duration::from_secs(8)).is_none());
        assert!(state.receive(
            &ChatboxEvent::from_server_announcement(None, "No sender".into()),
            next
        ));
        assert_eq!(state.visible(next).unwrap().text, "No sender");
    }

    fn dungeon_state() -> DungeonServerMessage {
        DungeonServerMessage::State {
            dungeon_id: 1,
            elapsed_secs: 0,
            time_limit_secs: 120,
            deaths: 0,
            trash_killed: 0,
            trash_total: 0,
            bosses: vec![],
        }
    }

    #[test]
    fn goddess_change_is_forwarded_to_the_tutorial_dispatch() {
        let entity_id = rose_game_common::messages::ClientEntityId(12);
        for active in [true, false] {
            let packet = Packet::from(&PacketServerGoddessMode { entity_id, active });
            assert!(matches!(
                super::super::decode_server(&packet).unwrap(),
                Some(message @ ServerMessage::GoddessMode { entity_id: actual, active: state })
                    if actual == entity_id && state == active && super::super::is_message(&message)
            ));
        }
    }

    #[test]
    fn dungeon_state_hides_only_tips_until_left() {
        let mut state = Announcements::default();
        let now = Instant::now();
        let tip = announcement("Tip", "Repair worn gear.");
        let system = announcement("System", "Server restart soon.");
        let entered = dungeon_state();

        assert!(state.receive(&tip, now));
        state.dungeon_update(&entered);
        assert!(state.visible(now).is_none());
        assert!(state.receive(&system, now));
        state.dungeon_update(&entered);
        assert!(!state.receive(&tip, now + Duration::from_secs(1)));
        let banner = state.visible(now).unwrap();
        assert_eq!(banner.text, "System : Server restart soon.");
        assert_eq!(banner.deadline, now + Duration::from_secs(8));
        state.dungeon_update(&DungeonServerMessage::Left);
        assert!(state.receive(&tip, now));
    }

    #[test]
    fn scheduled_banner_filters_only_the_overlay() {
        use bevy::{ecs::event::Events, prelude::Window, window::PrimaryWindow};
        use bevy_egui::{EguiContext, EguiUserTextures};

        use crate::events::{
            ConversationDialogEvent, LoadZoneEvent, NpcStoreEvent, PersonalStoreEvent,
        };

        let mut app = App::new();
        let (client_message_tx, _client_messages) = tokio::sync::mpsc::unbounded_channel();
        app.add_state::<AppState>()
            .insert_resource(State::new(AppState::Game))
            .insert_resource(GameConnection {
                client_message_tx,
                server_message_rx: crossbeam_channel::unbounded().1,
            })
            .init_resource::<Config>()
            .init_resource::<UiStateWindows>()
            .init_resource::<EguiUserTextures>()
            .add_event::<RoseBrowserEvent>()
            .add_event::<super::super::character_preview::CharacterPreviewEvent>()
            .add_event::<ChatboxEvent>()
            .add_event::<UiSoundEvent>()
            .add_event::<ConversationDialogEvent>()
            .add_event::<LoadZoneEvent>()
            .add_event::<NpcStoreEvent>()
            .add_event::<PersonalStoreEvent>();
        install(&mut app);
        let mut window_context = EguiContext::default();
        let ctx = window_context.get_mut().clone();
        app.world
            .spawn((Window::default(), PrimaryWindow, window_context));

        let frame = |app: &mut App| ctx.run(egui::RawInput::default(), |_| app.update());
        let shows_text = |output: &egui::FullOutput, expected: &str| {
            output.shapes.iter().any(|shape| {
                matches!(&shape.1, egui::Shape::Text(text) if text.galley.text() == expected)
            })
        };
        assert!(!shows_text(
            &frame(&mut app),
            "System : Server restart soon."
        ));

        let mut chatbox = app.world.resource::<Events<ChatboxEvent>>().get_reader();
        let calendar_start = "[Event] Master Artisan is now active for 32 minutes!";
        app.world.send_event(ChatboxEvent::from_server_announcement(
            None,
            calendar_start.into(),
        ));
        assert!(!shows_text(&frame(&mut app), calendar_start));
        assert!(chatbox
            .iter(app.world.resource::<Events<ChatboxEvent>>())
            .any(|line| { matches!(line, ChatboxEvent::System(text) if text == calendar_start) }));

        app.world
            .send_event(RoseBrowserEvent(ServerMessage::Dungeon(dungeon_state())));
        app.world
            .send_event(announcement("System", "Server restart soon."));
        app.world
            .send_event(announcement("Tip", "Repair worn gear."));
        let output = frame(&mut app);
        assert!(chatbox.iter(app.world.resource::<Events<ChatboxEvent>>()).any(|line| {
            matches!(line, ChatboxEvent::Announce(Some(sender), text) if sender == "Tip" && text == "Repair worn gear.")
        }));
        assert!(shows_text(&output, "System : Server restart soon."));
        assert!(!shows_text(&output, "Tip : Repair worn gear."));

        let calendar_end = "[Event] Master Artisan has ended.";
        app.world.send_event(ChatboxEvent::from_server_announcement(
            None,
            calendar_end.into(),
        ));
        let output = frame(&mut app);
        assert!(!shows_text(&output, calendar_end));
        assert!(shows_text(&output, "System : Server restart soon."));
        assert!(chatbox
            .iter(app.world.resource::<Events<ChatboxEvent>>())
            .any(|line| { matches!(line, ChatboxEvent::System(text) if text == calendar_end) }));

        app.world
            .send_event(RoseBrowserEvent(ServerMessage::Dungeon(
                DungeonServerMessage::Left,
            )));
        app.world
            .send_event(announcement("Tip", "Use the Help window."));
        assert!(shows_text(&frame(&mut app), "Tip : Use the Help window."));

        app.world.resource_mut::<Config>().interface.ui_theme = crate::resources::UiTheme::Classic;
        let output = frame(&mut app);
        assert!(shows_text(&output, "Tip : Use the Help window."));
        assert!(!output
            .shapes
            .iter()
            .any(|shape| matches!(&shape.1, egui::Shape::Circle(_))));

        app.world.remove_resource::<GameConnection>();
        assert!(!shows_text(&frame(&mut app), "Tip : Use the Help window."));
    }
}
