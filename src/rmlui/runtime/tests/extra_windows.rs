use super::*;

#[test]
fn new_windows_render_and_route_their_buttons_in_both_themes() {
    let _guard = HOST_LOCK.lock().unwrap_or_else(|err| err.into_inner());
    use Kind::{AdminPanel, CharacterPreview, Clan, Friends, Help, ItemMall};

    for (theme, dpi, width, height) in [
        (UiTheme::Modern, 1.0, WIDTH, REGULAR),
        (UiTheme::Modern, 2.0, 332.0, 260.0),
        (UiTheme::Classic, 2.0, 332.0, 260.0),
    ] {
        let mut host = Host::new(&[AdminPanel, CharacterPreview, Clan, Friends, Help, ItemMall]);
        host.port.theme = theme;
        host.dpi = dpi;
        host.width = width;
        host.height = height;

        for (kind, prefix, action) in [
            (
                CharacterPreview,
                "character-preview",
                "character-preview-reset",
            ),
            (Clan, "clan", "clan-tab-skills"),
            (Friends, "friends", "friends-refresh"),
            (ItemMall, "item-mall", "item-mall-purchases"),
            (Help, "help", "help-tab-controls"),
            (AdminPanel, "admin-panel", "admin-panel-tab-rates"),
        ] {
            let panel = kind.panel(&mut host.port);
            panel.visible = true;
            match kind {
                Clan => {
                    panel.set_class("clan-details", "progression-hidden", false);
                    panel.set_text("clan-name", "Court of the Four Kings");
                }
                ItemMall => {
                    panel.set_class("item-mall-detail-empty", "progression-hidden", true);
                    panel.set_class("item-mall-detail", "progression-hidden", false);
                    panel.set_text("item-mall-detail-name", "Mask and Sunglasses");
                    panel.set_slot("item-mall-detail-art", SlotVisual { sprite: Some(sprite(AMMO)), ..Default::default() });
                }
                AdminPanel => panel.set_structure(
                    "admin-panel-content",
                    r#"<div class="admin-card"><div class="admin-field"><span>Player name</span></div></div>"#.into(),
                    Vec::new(),
                ),
                _ => {}
            }
            eprintln!("Testing {kind:?} in {theme:?} at {width}×{height} ({dpi}×)");
            let output = host.frame([]);
            let window = host.rect(kind, &format!("{prefix}-window"));
            assert!(host.screen().contains_rect(window), "{kind:?} must fit");
            let titlebar = format!("{prefix}-titlebar");
            for id in [titlebar.as_str(), action] {
                let rect = host.rect(kind, id);
                assert!(window.contains_rect(rect), "{id} must fit in the window");
                assert!(has_glyphs(&host, &output, rect), "{id} label must render");
            }
            host.click(kind, action);
            host.expect_click(Some((kind, action)));
            let close = format!("{prefix}-close");
            host.click(kind, &close);
            host.expect_click(Some((kind, &close)));
            kind.panel(&mut host.port).visible = false;
            host.frame([]);
            assert!(host.runtime.visible_document(kind).is_none());
        }
    }
}

#[test]
fn support_teleport_player_sort_and_kick_work_in_both_themes() {
    use std::mem::take;

    use crate::{
        components::PlayerCharacter,
        events::ChatboxEvent,
        resources::{Account, AppState, GameConnection},
        rosebrowser_features::admin::{self, AdminMenu},
    };
    use bevy::{
        ecs::system::SystemState,
        prelude::{App, State},
        window::{PrimaryWindow, Window},
    };
    use bevy_egui::{EguiContext, EguiUserTextures};
    use rose_game_common::messages::client::ClientMessage;

    fn frame<const N: usize>(host: &mut Host, app: &mut App, events: [egui::Event; N]) {
        host.frame_with_ui(events, |port, windows, dnd| {
            app.world.insert_resource(take(port));
            app.world.insert_resource(take(windows));
            app.world.insert_resource(take(dnd));
            app.update();
            *port = app.world.remove_resource().unwrap();
            *windows = app.world.remove_resource().unwrap();
            *dnd = app.world.remove_resource().unwrap();
        });
    }

    fn click(host: &mut Host, app: &mut App, id: &str) {
        let runtime = &mut host.runtime;
        let doc = runtime.visible_document(Kind::AdminPanel).unwrap();
        let pos = runtime
            .logical_box(runtime.last_view.unwrap(), doc, id)
            .unwrap()
            .expect(id)
            .center();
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

    let _guard = HOST_LOCK.lock().unwrap_or_else(|err| err.into_inner());
    for (theme, dpi) in [(UiTheme::Modern, 1.0), (UiTheme::Classic, 2.0)] {
        let mut host = Host::new(&[Kind::AdminPanel]);
        host.port.theme = theme;
        host.dpi = dpi;
        let (client_message_tx, mut packets) = tokio::sync::mpsc::unbounded_channel();
        let mut app = App::new();
        app.add_state::<AppState>()
            .insert_resource(State::new(AppState::Game))
            .insert_resource(Account {
                username: "Tester".into(),
                password: String::new(),
                is_admin: false,
                is_support: true,
            })
            .insert_resource(GameConnection {
                client_message_tx,
                server_message_rx: crossbeam_channel::never(),
            })
            .init_resource::<EguiUserTextures>()
            .add_event::<ChatboxEvent>();
        admin::install(&mut app);
        app.world.spawn(PlayerCharacter);
        let mut context = EguiContext::default();
        *context.get_mut() = host.ctx.clone();
        app.world.spawn((Window::default(), PrimaryWindow, context));
        SystemState::<AdminMenu>::new(&mut app.world)
            .get_mut(&mut app.world)
            .toggle_from_menu();
        frame(&mut host, &mut app, []);
        frame(&mut host, &mut app, []);

        let runtime = &mut host.runtime;
        let doc = runtime.visible_document(Kind::AdminPanel).unwrap();
        assert_eq!(
            runtime.context.inner_rml(doc, "admin-panel-title").unwrap(),
            "Support Panel"
        );
        assert!(runtime
            .logical_box(runtime.last_view.unwrap(), doc, "admin-panel-tab-items")
            .unwrap()
            .is_none());
        const TELEPORT: &str = "admin-panel-support-teleport-map";
        click(&mut host, &mut app, TELEPORT);
        assert!(packets.try_recv().is_err());
        click(&mut host, &mut app, "admin-panel-support-zone");
        frame(&mut host, &mut app, [egui::Event::Text("2".into())]);
        click(&mut host, &mut app, TELEPORT);
        assert!(matches!(packets.try_recv(), Ok(ClientMessage::Chat { text }) if text == "/mm 2"));

        const KICK: &str = "admin-panel-support-kick";
        click(&mut host, &mut app, KICK);
        assert!(packets.try_recv().is_err());
        click(&mut host, &mut app, "admin-panel-support-kick-target");
        frame(
            &mut host,
            &mut app,
            [egui::Event::Text("RoseTester".into())],
        );
        click(&mut host, &mut app, KICK);
        assert!(packets.try_recv().is_err());
        let runtime = &mut host.runtime;
        let doc = runtime.visible_document(Kind::AdminPanel).unwrap();
        assert_eq!(
            runtime
                .context
                .inner_rml(doc, "admin-panel-confirm-title")
                .unwrap(),
            "Kick RoseTester?"
        );
        click(&mut host, &mut app, "admin-panel-cancel");
        assert!(packets.try_recv().is_err());
        click(&mut host, &mut app, KICK);
        click(&mut host, &mut app, "admin-panel-confirm");
        assert!(
            matches!(packets.try_recv(), Ok(ClientMessage::Chat { text }) if text == "/kick -- 'RoseTester'")
        );
        assert!(packets.try_recv().is_err());

        const REFRESH: &str = "admin-panel-refresh-players";
        const ALPHA: &str = "admin-panel-players-row-alpha";
        const BETA: &str = "admin-panel-players-row-Beta";
        for round in 0..2 {
            click(&mut host, &mut app, REFRESH);
            assert!(
                matches!(packets.try_recv(), Ok(ClientMessage::Chat { text }) if text == "/support_players")
            );
            for text in [
                "PLAYER_COUNT|2",
                "PLAYER|Beta|100|111",
                "PLAYER|alpha|9|211",
            ] {
                app.world
                    .send_event(ChatboxEvent::Whisper("Support Panel".into(), text.into()));
            }
            frame(&mut host, &mut app, []);
            frame(&mut host, &mut app, []);
            let first = |host: &mut Host| {
                let runtime = &mut host.runtime;
                let doc = runtime.visible_document(Kind::AdminPanel).unwrap();
                let list = runtime
                    .context
                    .inner_rml(doc, "admin-panel-players")
                    .unwrap();
                list.find(ALPHA).unwrap() < list.find(BETA).unwrap()
            };
            if round == 0 {
                assert!(first(&mut host));
                click(&mut host, &mut app, ALPHA);
                click(&mut host, &mut app, "admin-panel-sort-level");
                assert!(!first(&mut host));
                click(&mut host, &mut app, KICK);
                let runtime = &mut host.runtime;
                let doc = runtime.visible_document(Kind::AdminPanel).unwrap();
                assert_eq!(
                    runtime
                        .context
                        .inner_rml(doc, "admin-panel-confirm-title")
                        .unwrap(),
                    "Kick alpha?"
                );
                click(&mut host, &mut app, "admin-panel-cancel");
            } else {
                // Refresh keeps the level order, then reversing it restores alpha first.
                assert!(!first(&mut host));
                click(&mut host, &mut app, "admin-panel-sort-level");
                assert!(first(&mut host));
                click(&mut host, &mut app, "admin-panel-sort-job");
                assert!(!first(&mut host));
                click(&mut host, &mut app, "admin-panel-sort-name");
                assert!(first(&mut host));
            }
            assert!(packets.try_recv().is_err());
        }

        app.world.resource_mut::<Account>().is_support = false;
        frame(&mut host, &mut app, []);
        assert!(host.runtime.visible_document(Kind::AdminPanel).is_none());
        assert!(packets.try_recv().is_err());
    }
}

const ROSTER_AND_STORE_VIEWPORTS: [(UiTheme, f32, f32, f32); 3] = [
    (UiTheme::Modern, 1.0, WIDTH, REGULAR),
    (UiTheme::Modern, 2.0, 780.0, 540.0),
    (UiTheme::Classic, 2.0, 300.0, 260.0),
];

#[test]
fn friends_row_actions_fit_with_a_scrollbar() {
    let _guard = HOST_LOCK.lock().unwrap_or_else(|err| err.into_inner());
    const MESSAGE: &str = "friends-message-01";
    const REMOVE: &str = "friends-remove-01";
    let rows = (1..=13).map(|key| format!(r#"
        <div class="friends-row">
            <div class="friends-status">Offline</div><div class="friends-name">AdrianaReese</div>
            <div class="friends-actions">
                <button id="friends-message-{key:02x}" class="progression-button friends-action"><span>Message</span></button>
                <button id="friends-remove-{key:02x}" class="progression-button friends-action"><span>Remove</span></button>
            </div>
        </div>"#)).collect::<String>();
    for (theme, dpi, width, height) in ROSTER_AND_STORE_VIEWPORTS {
        let kind = Kind::Friends;
        let mut host = Host::new(&[Kind::Friends]);
        host.port.theme = theme;
        host.dpi = dpi;
        host.width = width;
        host.height = height;
        let panel = &mut host.port.friends;
        panel.visible = true;
        panel.set_text("friends-count", "0 online / 13 friends");
        panel.set_class("friends-empty", "progression-hidden", true);
        panel.set_structure(
            "friends-members",
            rows.clone(),
            vec![MESSAGE.into(), REMOVE.into()],
        );
        let output = host.frame([]);
        let viewport = host.rect(kind, "friends-scroll");
        let message = host.rect(kind, MESSAGE);
        let remove = host.rect(kind, REMOVE);
        near(
            message.center().y,
            remove.center().y,
            "roster buttons on the same line",
        );
        assert!(message.right() < remove.left());
        for (id, rect) in [(MESSAGE, message), (REMOVE, remove)] {
            assert!(
                rect.width() >= 65.0 && viewport.contains_rect(rect),
                "{id} clipped: {rect:?} in {viewport:?}"
            );
            assert!(has_glyphs(&host, &output, rect));
            host.click(kind, id);
            host.expect_click(Some((kind, id)));
        }
    }
}

#[test]
fn item_mall_tabs_keep_their_full_labels_beside_or_above_search() {
    let _guard = HOST_LOCK.lock().unwrap_or_else(|err| err.into_inner());
    const CATALOG: &str = "item-mall-catalog";
    const PURCHASES: &str = "item-mall-purchases";
    for (theme, dpi, width, height) in ROSTER_AND_STORE_VIEWPORTS {
        let kind = Kind::ItemMall;
        let mut host = Host::new(&[Kind::ItemMall]);
        host.port.theme = theme;
        host.dpi = dpi;
        host.width = width;
        host.height = height;
        host.port.item_mall.visible = true;
        host.port
            .item_mall
            .set_text("item-mall-purchases-label", "Purchases (103)");
        let output = host.frame([]);
        let viewport = host.rect(kind, "item-mall-content");
        let catalog = host.rect(kind, CATALOG);
        let purchases = host.rect(kind, PURCHASES);
        let search = host.rect(kind, "item-mall-search");
        near(
            catalog.center().y,
            purchases.center().y,
            "mall tabs on the same line",
        );
        assert!(catalog.right() < purchases.left());
        if width < 325.0 {
            assert!(search.top() >= purchases.bottom());
        } else {
            assert!(search.left() > purchases.right());
            near(
                search.center().y,
                purchases.center().y,
                "tabs and search on the same line",
            );
        }
        assert!(search.width() >= 110.0 && viewport.contains_rect(search));
        for (id, rect, min_width) in [(CATALOG, catalog, 58.0), (PURCHASES, purchases, 95.0)] {
            assert!(
                rect.width() >= min_width && rect.height() <= 30.0 && viewport.contains_rect(rect),
                "{id} must fit on one line: {rect:?} in {viewport:?}"
            );
            assert!(has_glyphs(&host, &output, rect));
            host.click(kind, id);
            host.expect_click(Some((kind, id)));
        }
    }
}

#[test]
fn preview_uses_the_bevy_texture_in_the_document_and_clears_it_on_close() {
    let _guard = HOST_LOCK.lock().unwrap_or_else(|err| err.into_inner());
    let kind = Kind::CharacterPreview;
    let mut host = Host::new(&[Kind::CharacterPreview]);
    host.dpi = 2.0;
    const VIEW: &str = "character-preview-view";
    const TEXTURE: egui::TextureId = egui::TextureId::User(897);
    host.port.character_preview.visible = true;
    host.port
        .character_preview
        .set_image(VIEW, TEXTURE, [384, 512]);

    let frame = host.frame([]);
    let rect = host.rect(kind, VIEW);
    near(rect.width() / rect.height(), 0.75, "preview aspect ratio");
    let viewport_mesh = frame
        .shapes
        .iter()
        .find_map(|shape| match &shape.1 {
            egui::Shape::Mesh(mesh) if mesh.texture_id == TEXTURE => Some(mesh),
            _ => None,
        })
        .expect("Character Preview must paint the existing native texture");
    let quad = viewport_mesh.calc_bounds();
    assert!(quad.contains(rect.center()));
    assert!(viewport_mesh
        .vertices
        .iter()
        .any(|vertex| vertex.uv == egui::pos2(0.0, 0.0) && vertex.pos == quad.min));
    assert!(viewport_mesh
        .vertices
        .iter()
        .any(|vertex| vertex.uv == egui::pos2(1.0, 1.0) && vertex.pos == quad.max));

    host.port.character_preview.clear_image(VIEW);
    let frame = host.frame([]);
    assert!(!frame
        .shapes
        .iter()
        .any(|shape| matches!(&shape.1, egui::Shape::Mesh(mesh) if mesh.texture_id == TEXTURE)));
}
