use std::{mem::take, path::Path, sync::Arc, time::Duration};

use bevy::{
    asset::AssetPlugin,
    input::keyboard::ScanCode,
    prelude::{
        AddAsset, App, Entity, Events, Image, Input, IntoSystemConfigs, KeyCode, MinimalPlugins,
        Startup, Update, Vec3,
    },
    window::{PrimaryWindow, Window},
};
use bevy_egui::{EguiContext, EguiUserTextures};
use rose_data::{SkillId, ZoneId};
use rose_file_readers::{HostFilesystemDevice, VirtualFilesystem};
use rose_game_common::{
    components::{
        BasicStatType, BasicStats, CharacterGender, CharacterInfo, Equipment, ExperiencePoints,
        HealthPoints, Hotbar, HotbarSlot, Inventory, Level, ManaPoints, MoveSpeed, SkillList,
        SkillPage, SkillPoints, SkillSlot, Stamina, StatPoints, StatusEffects, Team,
        UnionMembership,
    },
    messages::client::ClientMessage,
};
use tokio::sync::mpsc::{error::TryRecvError, unbounded_channel, UnboundedReceiver};

use super::{button, egui, Host, Kind, HOST_LOCK};
use crate::{
    components::{Cooldowns, PlayerCharacter},
    events::{ChatboxEvent, MessageBoxEvent, PlayerCommandEvent},
    resources::{load_ui_resources, GameConnection, VfsResource},
    ui::{
        ui_character_info_system, ui_hotbar_system, ui_message_box_system, ui_skill_list_system,
        ui_skill_tree_system, DragAndDropId,
    },
    Config, FilesystemConfig,
};

const ACTIVE_ICON: &str = "skills-slot-1-0-301";
const PASSIVE_ICON: &str = "skills-slot-2-0-202";

struct ProgressionHost {
    host: Host,
    app: App,
    player: Entity,
    packets: UnboundedReceiver<ClientMessage>,
}

impl ProgressionHost {
    fn new() -> anyhow::Result<Self> {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let vfs = VirtualFilesystem::new(vec![Box::new(HostFilesystemDevice::new(
            root.join("rosebrowser/client/data"),
        ))]);
        let data = crate::load_game_data_irose(
            &FilesystemConfig {
                shared_catalogs: root.join("rose-offline/rose-data-json/content"),
                client_catalogs: root.join("rosebrowser/content"),
                ..Default::default()
            },
            &vfs,
        )?;
        let mut skills = SkillList {
            pages: vec![SkillPage::new(1, 30), SkillPage::new(2, 30)],
        };
        // Heavy Attack and Melee Weapon Mastery rank 2; leave Physical Training unlearned.
        for id in [301, 202] {
            let skill = data.skills.get_skill(SkillId::new(id).unwrap()).unwrap();
            skills.add_skill(skill).expect("skill in an iROSE Job page");
        }
        let info = CharacterInfo {
            name: "Offline Soldier".into(),
            gender: CharacterGender::Male,
            race: 0,
            birth_stone: 0,
            job: 111,
            face: 0,
            hair: 0,
            rank: 0,
            fame: 0,
            fame_b: 0,
            fame_g: 0,
            revive_zone_id: ZoneId::new(1).unwrap(),
            revive_position: Vec3::ZERO,
            unique_id: 1,
        };
        let level = Level::new(50);
        let stats = BasicStats::default();
        let equipment = Equipment::default();
        let abilities = data.ability_value_calculator.calculate(
            &info,
            &level,
            &equipment,
            &stats,
            &skills,
            &StatusEffects::default(),
        );
        let mut cooldowns = Cooldowns::default();
        cooldowns.set_skill_cooldown(SkillId::new(301).unwrap(), Duration::from_secs(3));
        let host = Host::new(&[
            Kind::CharacterInfo,
            Kind::Skills,
            Kind::SkillTree,
            Kind::Quickbars,
            Kind::MessageBox,
        ]);
        let mut context = EguiContext::default();
        *context.get_mut() = host.ctx.clone();
        let mut fonts = egui::FontDefinitions::default();
        fonts.font_data.insert(
            "Ubuntu-M".into(),
            egui::FontData::from_static(include_bytes!("../../../fonts/Ubuntu-M.ttf")),
        );
        fonts.families.insert(
            egui::FontFamily::Name("Ubuntu-M".into()),
            vec!["Ubuntu-M".into()],
        );
        host.ctx.set_fonts(fonts);
        let (client_message_tx, packets) = unbounded_channel();
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default()))
            .add_asset::<Image>()
            .add_event::<ChatboxEvent>()
            .add_event::<PlayerCommandEvent>()
            .add_event::<MessageBoxEvent>()
            .init_resource::<EguiUserTextures>()
            .init_resource::<Input<KeyCode>>()
            .init_resource::<Input<ScanCode>>()
            .insert_resource(data)
            .insert_resource(Config::default())
            // Deliberately omit UI art, not skill data, to exercise the real fallback slot.
            .insert_resource(VfsResource {
                vfs: Arc::new(VirtualFilesystem::new(vec![])),
            })
            .insert_resource(GameConnection {
                client_message_tx,
                server_message_rx: crossbeam_channel::never(),
            })
            .add_systems(Startup, load_ui_resources)
            .add_systems(
                Update,
                (
                    ui_character_info_system,
                    ui_skill_list_system,
                    ui_skill_tree_system,
                    ui_hotbar_system,
                    ui_message_box_system,
                )
                    .chain(),
            );
        app.world.spawn((Window::default(), PrimaryWindow, context));
        let player = app
            .world
            .spawn((
                PlayerCharacter,
                info,
                level,
                stats,
                equipment,
                skills,
                HealthPoints::new(abilities.get_max_health()),
                ManaPoints::new(abilities.get_max_mana()),
                MoveSpeed::new(abilities.get_run_speed()),
                abilities,
                ExperiencePoints::new(0),
                Inventory::default(),
                SkillPoints::new(50),
                StatPoints::new(50),
                Stamina::default(),
            ))
            .insert((
                Team::default_character(),
                UnionMembership::default(),
                cooldowns,
                Hotbar::default(),
            ))
            .id();
        Ok(Self {
            host,
            app,
            player,
            packets,
        })
    }

    fn frame<const N: usize>(&mut self, events: [egui::Event; N]) {
        let app = &mut self.app;
        let _ = self.host.frame_with_ui(events, |port, windows, dnd| {
            app.world.insert_resource(take(port));
            app.world.insert_resource(take(windows));
            app.world.insert_resource(take(dnd));
            app.update();
            *port = app.world.remove_resource().unwrap();
            *windows = app.world.remove_resource().unwrap();
            *dnd = app.world.remove_resource().unwrap();
        });
    }

    #[track_caller]
    fn click(&mut self, kind: Kind, id: &str) {
        // Dynamic plus buttons and tree rows aren't part of the frame's slot-box cache.
        let runtime = &mut self.host.runtime;
        let doc = runtime.visible_document(kind).expect("visible popup");
        let pos = runtime
            .logical_box(runtime.last_view.unwrap(), doc, id)
            .unwrap_or_else(|err| panic!("{id}: {err}"))
            .expect("visible control")
            .center();
        self.frame([
            egui::Event::PointerMoved(pos),
            button(pos, true),
            button(pos, false),
        ]);
        self.host.expect_hover(Some((kind, id)));
        // RmlUi publishes activations in present; the Bevy systems consume them next frame.
        self.frame([]);
    }

    #[track_caller]
    fn expect_no_packets(&mut self) {
        assert!(
            matches!(self.packets.try_recv(), Err(TryRecvError::Empty)),
            "unexpected UI request"
        );
    }

    #[track_caller]
    fn packet(&mut self) -> ClientMessage {
        let packet = self.packets.try_recv().expect("one UI request");
        self.expect_no_packets();
        packet
    }

    fn take_commands(&mut self) -> Vec<PlayerCommandEvent> {
        self.app
            .world
            .resource_mut::<Events<PlayerCommandEvent>>()
            .drain()
            .collect()
    }

    fn respond_to_learn(&mut self, accepted: bool) {
        self.click(Kind::SkillTree, "skill-tree-learn-231-231");
        self.expect_no_packets();
        assert_eq!(
            self.host.markup(Kind::MessageBox, "message-box-message"),
            "Learn Physical Training for 4 SP?"
        );
        self.click(
            Kind::MessageBox,
            if accepted {
                "message-box-ok"
            } else {
                "message-box-cancel"
            },
        );
        assert!(self
            .host
            .runtime
            .visible_document(Kind::MessageBox)
            .is_none());
    }
}

#[test]
#[ignore = "requires extracted RoseBrowser assets"]
fn offline_progression_actions() -> anyhow::Result<()> {
    use Kind::{CharacterInfo as Character, Quickbars, SkillTree, Skills};

    let _guard = HOST_LOCK.lock().unwrap_or_else(|err| err.into_inner());
    let mut ui = ProgressionHost::new()?;
    ui.host.windows.character_info_open = true;
    ui.frame([]);
    ui.click(Character, "character-plus-str");
    assert!(matches!(
        ui.packet(),
        ClientMessage::IncreaseBasicStat {
            basic_stat_type: BasicStatType::Strength,
        }
    ));
    ui.click(Character, "character-exp-toggle");
    assert!(matches!(ui.packet(), ClientMessage::Chat { text } if text == "/noexp"));
    ui.click(Character, "character-exp-toggle");
    ui.expect_no_packets();
    let paused = "NOEXP|Experience gain disabled.";
    for reply in [
        ChatboxEvent::Whisper("Other Player".into(), paused.into()),
        ChatboxEvent::Whisper("SERVER".into(), format!("{paused} ")),
    ] {
        ui.app.world.send_event(reply);
        ui.frame([]);
        assert!(ui
            .host
            .panel(Character)
            .rect("character-exp-tick")
            .is_none());
        let status = ui.host.markup(Character, "character-exp-status");
        assert!(status.contains("Waiting for confirmation"), "{status}");
    }
    ui.click(Character, "character-close");
    assert!(ui.host.runtime.visible_document(Character).is_none());
    ui.app
        .world
        .send_event(ChatboxEvent::Whisper("SERVER".into(), paused.into()));
    ui.frame([]);
    ui.frame([]); // Age the reply out of Bevy's event buffer before reopening.
    assert!(ui.host.runtime.visible_document(Character).is_none());
    ui.host.windows.character_info_open = true;
    ui.frame([]);
    assert!(ui
        .host
        .panel(Character)
        .rect("character-exp-tick")
        .is_some());
    assert_eq!(ui.host.markup(Character, "character-exp-status"), "");
    ui.click(Character, "character-close");
    ui.expect_no_packets();

    ui.host.windows.skill_list_open = true;
    ui.frame([]);
    ui.click(Skills, "skills-tab-job");
    let icon = ui.host.markup(Skills, ACTIVE_ICON);
    assert!(icon.contains("progression-art-fallback"));
    ui.click(Skills, ACTIVE_ICON);
    assert_eq!(
        ui.host.markup(Skills, "skills-selected-name"),
        "Heavy Attack (Lv. 1)"
    );
    assert_eq!(
        ui.host.markup(Skills, "skills-selected-status"),
        "Cooldown: 3.0s"
    );
    assert!(ui.take_commands().is_empty());
    ui.click(Skills, "skills-use");
    assert!(
        ui.take_commands().is_empty(),
        "cannot use a skill on cooldown"
    );
    ui.app
        .world
        .get_mut::<Cooldowns>(ui.player)
        .unwrap()
        .skills
        .clear();
    ui.frame([]);
    ui.click(Skills, "skills-use");
    assert!(matches!(
        ui.take_commands().as_slice(),
        [PlayerCommandEvent::UseSkill(SkillSlot(1, 0))]
    ));
    ui.click(Skills, "skills-upgrade-1-0-301");
    assert!(matches!(
        ui.packet(),
        ClientMessage::LevelUpSkill {
            skill_slot: SkillSlot(1, 0)
        }
    ));

    ui.click(Skills, ACTIVE_ICON);
    assert!(
        ui.take_commands().is_empty(),
        "the upgrade click is not an icon click"
    );
    ui.click(Skills, ACTIVE_ICON);
    assert!(matches!(
        ui.take_commands().as_slice(),
        [PlayerCommandEvent::UseSkill(SkillSlot(1, 0))]
    ));

    ui.app
        .world
        .get_mut::<SkillPoints>(ui.player)
        .unwrap()
        .points = 0;
    ui.frame([]);
    ui.click(Skills, "skills-upgrade-1-0-301");
    ui.expect_no_packets();
    ui.app
        .world
        .get_mut::<SkillPoints>(ui.player)
        .unwrap()
        .points = 50;

    ui.click(Skills, "skills-tab-passive");
    ui.click(Skills, PASSIVE_ICON);
    assert_eq!(ui.host.markup(Skills, "skills-selected-status"), "Passive");
    assert!(ui.take_commands().is_empty());
    ui.click(Skills, "skills-use");
    assert!(ui.take_commands().is_empty(), "cannot use a passive skill");
    ui.click(Skills, "skills-tab-active");
    let from = ui.host.rect(Skills, ACTIVE_ICON).center();
    let to = ui.host.rect(Quickbars, "quick-slot-0").center();
    ui.frame([egui::Event::PointerMoved(from), button(from, true)]);
    assert!(matches!(
        ui.host.dnd.dragged_item,
        Some(DragAndDropId::Skill(SkillSlot(1, 0)))
    ));
    ui.frame([egui::Event::PointerMoved(to), button(to, false)]);
    assert!(ui.host.dnd.dragged_item.is_none());
    assert!(matches!(
        ui.take_commands().as_slice(),
        [PlayerCommandEvent::SetHotbar(
            0,
            0,
            Some(HotbarSlot::Skill(SkillSlot(1, 0)))
        )]
    ));
    ui.expect_no_packets();

    ui.click(Skills, "skills-tree");
    assert!(ui.host.runtime.visible_document(SkillTree).is_some());
    let nodes = ui.host.markup(SkillTree, "skill-tree-nodes-0");
    assert!(nodes.contains("skill-tree-upgrade-201-202"));
    ui.click(SkillTree, "skill-tree-branch-1");
    ui.click(SkillTree, "skill-tree-node-231-231");
    assert!(ui.host.runtime.visible_document(Kind::MessageBox).is_none());
    ui.expect_no_packets();
    ui.respond_to_learn(false);
    ui.expect_no_packets();
    ui.respond_to_learn(true);
    assert!(matches!(ui.packet(), ClientMessage::LearnSkill { skill_id } if skill_id.get() == 231));
    ui.click(Skills, "skills-tree");
    assert!(ui.host.runtime.visible_document(SkillTree).is_none());
    ui.expect_no_packets();
    Ok(())
}
