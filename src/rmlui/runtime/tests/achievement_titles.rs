use std::mem::take;

use bevy::{
    prelude::{App, Mut, Update},
    window::{PrimaryWindow, Window},
};
use bevy_egui::{EguiContext, EguiUserTextures};
use rose_game_common::messages::{
    achievement::AchievementProgress, client::ClientMessage, ClientEntityId,
};

use super::*;
use crate::{
    asset_source::{AssetDirectory, SHARED_CATALOGS_PREFIX},
    components::PlayerCharacter,
    resources::GameConnection,
    rosebrowser_features::{
        achievement_titles::{EquippedTitleIds, TitleCatalog, TitleSession},
        test_pack,
    },
    ui::ui_achievement_titles_system,
};

const TITLES: Kind = Kind::AchievementTitles;
const PLAYER_ID: ClientEntityId = ClientEntityId(42);

fn frame<const N: usize>(
    host: &mut Host,
    app: &mut App,
    events: [egui::Event; N],
) -> egui::FullOutput {
    host.frame_with_ui(events, |port, windows, _| {
        app.world.insert_resource(take(port));
        app.world.insert_resource(take(windows));
        app.update();
        *port = app.world.remove_resource().unwrap();
        *windows = app.world.remove_resource().unwrap();
    })
}

fn title_box(host: &mut Host, id: &str) -> egui::Rect {
    let doc = host.runtime.visible_document(TITLES).unwrap();
    let view = host.runtime.last_view.unwrap();
    host.runtime.logical_box(view, doc, id).unwrap().unwrap()
}

fn click(host: &mut Host, app: &mut App, id: &str) {
    let pos = title_box(host, id).center();
    frame(
        host,
        app,
        [
            egui::Event::PointerMoved(pos),
            button(pos, true),
            button(pos, false),
        ],
    );
    frame(host, app, []);
}

#[test]
fn titles_route_character_entry_and_render_plain_text_in_both_themes() -> Result<()> {
    let _guard = HOST_LOCK.lock().unwrap_or_else(|err| err.into_inner());
    let path = format!("{SHARED_CATALOGS_PREFIX}/achievements.json");
    let vfs = test_pack::vfs(&[(&path, br##"{"format_version":1,"titles":[
        {"id":9,"category":"challenge","sort_order":4,"parent_id":12,"color":"#AAEEFF","icon":3,
         "name":"Scout","name_en":"Scout <b>&</b> {{data}}","description":"Defeat Jelly King.","bonuses":[[18,5]],
         "goal":{"kind":"kills","target":1,"npc_ids":[203]}},
        {"id":12,"category":"challenge","sort_order":7,"parent_id":0,"color":"#FFEEAA","icon":4,
         "name":"Leader","description":"Reach level 10.","bonuses":[],"goal":{"kind":"level","target":10}},
        {"id":3,"category":"event","sort_order":2,"parent_id":0,"color":"#FFEEAA","icon":5,
         "name":"Traveler","description":"Reach level 220.","bonuses":[],"goal":null}
    ]}"##)]);

    for (theme, dpi, height) in [
        (UiTheme::Modern, 1.0, REGULAR),
        (UiTheme::Classic, 2.0, SHORT),
    ] {
        let mut host = Host::new(&[Kind::CharacterInfo, TITLES]);
        host.port.theme = theme;
        host.dpi = dpi;
        host.height = height;
        host.port.character_info.visible = true;
        let output = host.frame([]);
        assert!(has_glyphs(
            &host,
            &output,
            host.rect(Kind::CharacterInfo, "character-titles")
        ));
        host.click(Kind::CharacterInfo, "character-titles");
        host.expect_click(Some((Kind::CharacterInfo, "character-titles")));
        host.windows.achievement_titles_open = true;

        let mut app = App::new();
        let (client_message_tx, mut outgoing) = tokio::sync::mpsc::unbounded_channel();
        app.insert_resource(GameConnection {
            client_message_tx,
            server_message_rx: crossbeam_channel::never(),
        })
        .insert_resource(TitleCatalog::load(AssetDirectory::Packed(
            &vfs,
            SHARED_CATALOGS_PREFIX,
        ))?)
        .init_resource::<EguiUserTextures>()
        .add_systems(Update, ui_achievement_titles_system);
        let mut context = EguiContext::default();
        *context.get_mut() = host.ctx.clone();
        app.world.spawn((PrimaryWindow, Window::default(), context));
        let entity = app.world.spawn(PlayerCharacter).id();

        let output = frame(&mut host, &mut app, []);
        let window = host.rect(TITLES, "titles-window");
        assert!(host.screen().contains_rect(window.shrink(1.0)));
        for id in [
            "titles-titlebar",
            "titles-challenge",
            "titles-event",
            "titles-equip",
            "titles-remove",
            "titles-status",
        ] {
            let rect = host.rect(TITLES, id);
            assert!(window.contains_rect(rect));
            assert!(has_glyphs(&host, &output, rect), "missing label: {id}");
        }
        assert_eq!(host.markup(TITLES, "titles-selected-name"), "Leader");
        assert_eq!(
            host.markup(TITLES, "titles-status"),
            "Waiting for title data from the server…"
        );
        assert!(host
            .port
            .achievement_titles
            .rect("titles-equipped")
            .is_none());
        let root = title_box(&mut host, "titles-name-12");
        let child = title_box(&mut host, "titles-name-9");
        assert!(child.top() > root.top());
        near(child.left() - root.left(), 16.0, "title child indentation");
        click(&mut host, &mut app, "titles-row-9");
        for id in ["titles-selected-name", "titles-name-9"] {
            let text = host.markup(TITLES, id);
            assert!(
                text.contains("Scout &lt;b&gt;&amp;&lt;/b&gt; {{data}}"),
                "{text}"
            );
        }
        assert_eq!(
            host.markup(TITLES, "titles-selected-progress"),
            "Target kills: — / 1"
        );
        assert_eq!(
            host.markup(TITLES, "titles-selected-bonuses"),
            "Bonuses: Attack Power +5"
        );
        click(&mut host, &mut app, "titles-equip");
        click(&mut host, &mut app, "titles-remove");
        assert!(matches!(
            outgoing.try_recv(),
            Err(tokio::sync::mpsc::error::TryRecvError::Empty)
        ));

        app.init_resource::<TitleSession>();
        app.world
            .resource_scope(|world, mut titles: Mut<TitleSession>| {
                titles.join_zone(
                    PLAYER_ID,
                    world.get_resource::<TitleCatalog>(),
                    world.resource(),
                );
                titles.receive_status(
                    true,
                    [12, 9]
                        .map(|id| AchievementProgress {
                            id,
                            progress: 10,
                            unlocked: true,
                        })
                        .into(),
                );
                titles.receive_equipped(PLAYER_ID, EquippedTitleIds::default());
            });
        assert!(matches!(
            outgoing.try_recv()?,
            ClientMessage::AchievementStatusRequest
        ));
        frame(&mut host, &mut app, []);
        assert_eq!(host.markup(TITLES, "titles-state-9"), "Unlocked");
        assert_eq!(host.markup(TITLES, "titles-equipped"), "Equipped: None");
        click(&mut host, &mut app, "titles-equip");
        assert!(matches!(
            outgoing.try_recv()?,
            ClientMessage::AchievementEquip {
                primary: 12,
                child: 9
            }
        ));
        assert_eq!(host.markup(TITLES, "titles-equipped"), "Equipped: None");
        click(&mut host, &mut app, "titles-equip");
        assert!(outgoing.try_recv().is_err());
        app.world.resource_mut::<TitleSession>().receive_equipped(
            PLAYER_ID,
            EquippedTitleIds {
                primary: 12,
                child: 9,
            },
        );
        frame(&mut host, &mut app, []);
        assert_eq!(host.markup(TITLES, "titles-state-12"), "Equipped");
        assert_eq!(host.markup(TITLES, "titles-state-9"), "Equipped");
        click(&mut host, &mut app, "titles-remove");
        assert!(matches!(
            outgoing.try_recv()?,
            ClientMessage::AchievementEquip {
                primary: 0,
                child: 0
            }
        ));
        assert_eq!(host.markup(TITLES, "titles-state-9"), "Equipped");
        app.world
            .resource_mut::<TitleSession>()
            .receive_equipped(PLAYER_ID, EquippedTitleIds::default());
        frame(&mut host, &mut app, []);
        assert_eq!(host.markup(TITLES, "titles-equipped"), "Equipped: None");

        click(&mut host, &mut app, "titles-event");
        assert_eq!(host.markup(TITLES, "titles-selected-name"), "Traveler");
        assert_eq!(host.markup(TITLES, "titles-state-3"), "Unavailable");
        assert_eq!(
            host.markup(TITLES, "titles-selected-progress"),
            "Condition unavailable on this server."
        );
        click(&mut host, &mut app, "titles-challenge");
        assert_eq!(host.markup(TITLES, "titles-selected-name"), "Leader");

        host.windows.create_clan_open = true;
        click(&mut host, &mut app, "titles-close");
        assert!(host.windows.achievement_titles_open);
        host.windows.create_clan_open = false;
        frame(&mut host, &mut app, []);
        click(&mut host, &mut app, "titles-close");
        assert!(host.runtime.visible_document(TITLES).is_none());
        host.windows.achievement_titles_open = true;
        frame(&mut host, &mut app, []);
        app.world.despawn(entity);
        frame(&mut host, &mut app, []);
        assert!(!host.windows.achievement_titles_open);
        assert!(host.runtime.visible_document(TITLES).is_none());
    }
    Ok(())
}
