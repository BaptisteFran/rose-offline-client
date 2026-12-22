use std::{mem::take, path::Path, sync::Arc};

use bevy::{
    asset::AssetPlugin,
    prelude::{AddAsset, App, Entity, Image, MinimalPlugins, Startup, Vec3},
    window::PrimaryWindow,
};
use bevy_egui::{EguiContext, EguiUserTextures};
use rose_data::{
    Item, ItemClass, ItemReference, ItemType, SkillId, StackableItem, PRODUCT_MAKE_SLOTS,
};
use rose_file_readers::{HostFilesystemDevice, VirtualFilesystem};
use rose_game_common::{
    components::{Inventory, InventoryPageType, ItemSlot, SkillList, SkillPage, SkillSlot},
    messages::{client::ClientMessage, server::ServerMessage},
};
use tokio::sync::mpsc::{error::TryRecvError, unbounded_channel, UnboundedReceiver};

use crate::{
    components::{ClientEntityName, PlayerCharacter, Position},
    events::{ChatboxEvent, PersonalStoreEvent},
    resources::{
        load_ui_resources, ClientEntityList, GameConnection, GameData, SelectedTarget, VfsResource,
    },
    rosebrowser_features::{add_artisan_for_test, ArtisanRequest, RoseBrowserEvent},
    FilesystemConfig,
};

use super::*;

const KINDS: &[Kind] = &[
    Kind::Craft,
    Kind::CraftShopSetup,
    Kind::InscribeScroll,
    Kind::Disassemble,
];
const WINDOW: &str = "artisan-window";
const TITLEBAR: &str = "artisan-titlebar";
const CLOSE: &str = "artisan-close";
const CRAFT_TYPE: &str = "artisan-craft-type";
const RECIPES: &str = "artisan-recipe-list";
const DETAIL: &str = "artisan-craft-detail";
const FIRST_ROW: &str = "artisan-test-row-0";
const LAST_ROW: &str = "artisan-test-row-23";

fn assert_window_size(host: &Host, kind: Kind, [width, height]: [f32; 2]) -> egui::Rect {
    let window = host.rect(kind, WINDOW);
    assert!(host.screen().contains_rect(window), "{kind:?}: {window:?}");
    near(
        window.width(),
        width.min(host.width - 12.0),
        "Artisan width",
    );
    near(
        window.height(),
        height.min(host.height - 12.0),
        "Artisan height",
    );
    window
}

fn assert_no_legacy_controls(host: &mut Host, kind: Kind) {
    let window = host.markup(kind, WINDOW);
    for removed in [
        "artisan-tab",
        "artisan-source-",
        "artisan-browse",
        "artisan-mat-choice-",
        "artisan-blank-host",
        "artisan-disassemble-choice",
    ] {
        assert!(!window.contains(removed), "{kind:?} still has {removed}");
    }
}

fn tap(pos: egui::Pos2) -> [egui::Event; 3] {
    [
        egui::Event::PointerMoved(pos),
        button(pos, true),
        button(pos, false),
    ]
}

#[test]
fn artisan_popups_render_and_release_the_pointer_in_both_themes() {
    let _guard = HOST_LOCK.lock().unwrap_or_else(|err| err.into_inner());
    for (theme, dpi, alpha) in [
        (UiTheme::Modern, 1.0, 237.0),
        (UiTheme::Classic, 2.0, 179.0),
    ] {
        let mut host = Host::new(KINDS);
        host.port.theme = theme;
        host.dpi = dpi;
        host.frame([]);
        for (kind, title, size, footer) in [
            (Kind::Craft, "Crafting", [530.0, 500.0], "artisan-make"),
            (
                Kind::CraftShopSetup,
                "Craft Shop",
                [330.0, 375.0],
                "artisan-workshop-cancel",
            ),
            (
                Kind::InscribeScroll,
                "Write a Buff Scroll",
                [320.0, 340.0],
                "artisan-inscribe-close",
            ),
            (
                Kind::Disassemble,
                "Disassemble",
                [320.0, 380.0],
                "artisan-break",
            ),
        ] {
            assert!(host.runtime.visible_document(kind).is_none());
            kind.panel(&mut host.port).visible = true;
            let output = host.frame([]);
            let window = assert_window_size(&host, kind, size);
            assert_eq!(host.markup(kind, "artisan-title"), title);
            assert_no_legacy_controls(&mut host, kind);
            for id in [TITLEBAR, footer] {
                let rect = host.rect(kind, id);
                assert!(window.contains_rect(rect), "{kind:?}/{id}: {rect:?}");
                assert!(
                    has_glyphs(&host, &output, rect),
                    "{kind:?}/{id} did not render"
                );
            }
            for &other in KINDS.iter().filter(|&&other| other != kind) {
                assert!(host.runtime.visible_document(other).is_none());
                assert!(host.panel(other).rect(WINDOW).is_none());
            }
            near(
                window.center().x,
                host.screen().center().x,
                "Artisan center x",
            );
            near(
                window.center().y,
                host.screen().center().y,
                "Artisan center y",
            );
            near(
                surface_alpha_at(&output, window.min + egui::vec2(12.0, 12.0)),
                alpha,
                "Artisan theme chrome",
            );

            let close = host.rect(kind, CLOSE).center();
            host.click(kind, CLOSE);
            host.expect_click(Some((kind, CLOSE)));
            host.frame(tap(host.screen().min + egui::vec2(2.0, 2.0)));
            host.expect_click(None);
            assert!(!host.port.pointer_over_ui());

            host.windows.menu_open = true;
            host.frame(tap(close));
            assert!(host.runtime.visible_document(kind).is_none());
            host.expect_click(None);
            host.windows.menu_open = false;
            host.frame([]);
            assert!(host.runtime.visible_document(kind).is_some());
            kind.panel(&mut host.port).visible = false;
            host.frame([]);
            host.frame(tap(close));
            host.expect_click(None);
            assert!(!host.port.pointer_over_ui());
        }
    }
}

fn fill_scroller(panel: &mut Panel, list: &str, preview: bool) {
    let (tag, class) = if preview {
        ("div", "artisan-item-row artisan-preview-row")
    } else {
        ("button", "artisan-row")
    };
    let rows: Vec<_> = (0..24).map(|i| format!("artisan-test-row-{i}")).collect();
    let markup = rows
        .iter()
        .enumerate()
        .map(|(i, id)| format!(r#"<{tag} id="{id}" class="{class}"><span class="artisan-row-label">Item {i}</span></{tag}>"#))
        .collect::<String>();
    panel.set_structure(list, markup, rows);
}

fn scroll_to_last_row(host: &mut Host, kind: Kind, viewport: &str, footer: &str) {
    let list = host.rect(kind, viewport);
    let action = host.rect(kind, footer);
    assert!(host.rect(kind, WINDOW).contains_rect(action));
    assert!(list.contains(host.rect(kind, FIRST_ROW).center()));
    assert!(host
        .panel(kind)
        .scrolled_hit_rect(LAST_ROW, viewport)
        .is_none());
    let before = host.rect(kind, LAST_ROW).top();
    host.frame([
        egui::Event::PointerMoved(list.center()),
        egui::Event::Scroll(egui::vec2(0.0, -320.0)),
    ]);
    assert!(
        host.rect(kind, LAST_ROW).top() < before,
        "{kind:?} did not scroll"
    );

    let doc = host.runtime.visible_document(kind).unwrap();
    host.runtime
        .context
        .scroll_to_bottom(doc, viewport)
        .unwrap();
    host.runtime.context.render().unwrap();
    host.frame([]);
    assert!(list.contains(host.rect(kind, LAST_ROW).center()));
    assert_eq!(host.rect(kind, footer), action, "{kind:?} footer moved");
}

#[test]
fn artisan_craft_select_and_recipe_scroll_work_on_short_screens() {
    let _guard = HOST_LOCK.lock().unwrap_or_else(|err| err.into_inner());
    let kind = Kind::Craft;
    for theme in [UiTheme::Modern, UiTheme::Classic] {
        let mut host = Host::new(&[Kind::Craft]);
        host.port.theme = theme;
        host.dpi = 2.0;
        host.width = 480.0;
        host.height = 360.0;
        let panel = &mut host.port.craft;
        panel.visible = true;
        panel.set_markup(
            CRAFT_TYPE,
            r#"<option value="0">Garnet</option><option id="artisan-test-type-ruby" value="1">Ruby</option>"#,
        );
        panel.set_form_control(CRAFT_TYPE.into(), "0".into(), false);
        fill_scroller(panel, RECIPES, false);
        let output = host.frame([]);
        let window = assert_window_size(&host, kind, [530.0, 500.0]);
        let detail = host.rect(kind, DETAIL);
        assert!(window.contains_rect(host.rect(kind, RECIPES)));
        assert!(window.contains_rect(detail));
        assert!(has_glyphs(&host, &output, host.rect(kind, FIRST_ROW)));
        host.click(kind, FIRST_ROW);
        host.expect_click(Some((kind, FIRST_ROW)));

        let select = host.rect(kind, CRAFT_TYPE).center();
        host.frame(tap(select));
        let view = host.runtime.last_view.unwrap();
        let top = host.screen().top();
        // The select's native option widgets are hit-testable but do not expose normal element boxes.
        let choice = (1..host.height as u32)
            .map(|y| egui::pos2(select.x, top + y as f32))
            .find(|&at| {
                host.runtime
                    .hit(view, at)
                    .unwrap()
                    .is_some_and(|(doc, id)| doc == kind && id == "artisan-test-type-ruby")
            })
            .expect("visible Ruby option");
        host.frame(tap(choice));
        assert_eq!(
            host.port
                .craft
                .take_form_changes()
                .get(CRAFT_TYPE)
                .map(String::as_str),
            Some("1")
        );
        scroll_to_last_row(&mut host, kind, RECIPES, "artisan-make");
        host.click(kind, LAST_ROW);
        host.expect_click(Some((kind, LAST_ROW)));

        let slot = "artisan-mat-slot-5";
        assert!(host.port.craft.scrolled_hit_rect(slot, DETAIL).is_none());
        let doc = host.runtime.visible_document(kind).unwrap();
        let make = host.rect(kind, "artisan-make");
        host.runtime.context.scroll_to_bottom(doc, DETAIL).unwrap();
        host.runtime.context.render().unwrap();
        host.frame([]);
        assert_eq!(host.rect(kind, "artisan-make"), make);
        let target = host.rect(kind, slot);
        assert!(detail.contains_rect(target));
        host.dnd.dragged_item = Some(DragAndDropId::Inventory(ItemSlot::Inventory(
            InventoryPageType::Materials,
            0,
        )));
        host.frame(tap(target.center()));
        host.expect_hover(Some((kind, slot)));
        host.expect_click(None);
        assert!(host.port.pointer_over_ui());
    }
}

#[test]
fn artisan_compact_popups_scroll_without_moving_their_footers() {
    let _guard = HOST_LOCK.lock().unwrap_or_else(|err| err.into_inner());
    for theme in [UiTheme::Modern, UiTheme::Classic] {
        let mut host = Host::new(&[
            Kind::CraftShopSetup,
            Kind::InscribeScroll,
            Kind::Disassemble,
        ]);
        host.port.theme = theme;
        host.height = 340.0;
        for (kind, content, viewport, footer) in [
            (
                Kind::CraftShopSetup,
                "artisan-offer-list",
                "artisan-offer-list",
                "artisan-workshop-cancel",
            ),
            (
                Kind::InscribeScroll,
                "artisan-buff-list",
                "artisan-buff-list",
                "artisan-inscribe-close",
            ),
            (
                Kind::Disassemble,
                "artisan-disassemble-preview",
                "artisan-disassemble-scroll",
                "artisan-break",
            ),
        ] {
            let panel = kind.panel(&mut host.port);
            panel.visible = true;
            fill_scroller(panel, content, kind == Kind::Disassemble);
            host.frame([]);
            scroll_to_last_row(&mut host, kind, viewport, footer);
            host.click(kind, footer);
            host.expect_click(Some((kind, footer)));
            kind.panel(&mut host.port).visible = false;
            host.frame([]);
        }
    }
}

#[test]
fn artisan_drag_targets_avoid_inventory_and_stack_above_the_map() {
    let _guard = HOST_LOCK.lock().unwrap_or_else(|err| err.into_inner());
    let mut host = Host::new(&[
        Kind::Inventory,
        Kind::Minimap,
        Kind::Craft,
        Kind::Disassemble,
    ]);
    host.width = 960.0;
    host.height = 680.0;
    for kind in [Kind::Craft, Kind::Disassemble] {
        host.port.inventory.visible = false;
        host.port.minimap.visible = false;
        kind.panel(&mut host.port).visible = true;
        host.frame([]);
        let centered = host.rect(kind, WINDOW);

        let inventory = &mut host.port.inventory;
        inventory.visible = true;
        inventory.set_property("inventory-placement", "left", "590dp");
        inventory.set_property("inventory-placement", "top", "110dp");
        inventory.set_property("inventory-placement", "margin-top", "0");
        host.frame([]);
        host.frame([]);
        let bag = host.rect(Kind::Inventory, "inventory-window");
        assert!(
            centered.intersects(bag),
            "{kind:?} did not start over inventory"
        );
        assert!(host.rect(kind, WINDOW).right() < bag.left());

        host.port.minimap.visible = true;
        host.port
            .minimap
            .set_class("rose-minimap", "minimap-expanded", true);
        host.frame([]);
        assert!(host
            .rect(Kind::Minimap, "minimap-viewport")
            .contains(host.rect(kind, CLOSE).center()));
        host.click(kind, CLOSE);
        host.expect_click(Some((kind, CLOSE)));
        kind.panel(&mut host.port).visible = false;
    }
}

fn load_artisan_data() -> anyhow::Result<(GameData, FilesystemConfig)> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let filesystem = FilesystemConfig {
        shared_catalogs: root.join("rose-offline/rose-data-json/content"),
        client_catalogs: root.join("rosebrowser/content"),
        ..Default::default()
    };
    let vfs = VirtualFilesystem::new(vec![Box::new(HostFilesystemDevice::new(
        root.join("rosebrowser/client/data"),
    ))]);
    Ok((crate::load_game_data_irose(&filesystem, &vfs)?, filesystem))
}

fn learn_job_skill(data: &GameData, skills: &mut SkillList, id: u16) -> SkillSlot {
    let skill = data
        .skills
        .get_skill(SkillId::new(id).unwrap())
        .expect("catalogued job skill");
    skills.add_skill(skill).expect("learned job skill").0
}

struct ArtisanApp {
    host: Host,
    app: App,
    player: Entity,
    packets: UnboundedReceiver<ClientMessage>,
    craft_material_counts: [Option<usize>; PRODUCT_MAKE_SLOTS],
}

impl ArtisanApp {
    fn new(
        data: GameData,
        filesystem: FilesystemConfig,
        inventory: Inventory,
        skills: SkillList,
    ) -> Self {
        let host = Host::new(KINDS);
        let mut context = EguiContext::default();
        *context.get_mut() = host.ctx.clone();
        let mut fonts = egui::FontDefinitions::default();
        fonts.font_data.insert(
            "Ubuntu-M".into(),
            egui::FontData::from_static(BUNDLED_FONT.embedded),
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
            .add_event::<RoseBrowserEvent>()
            .add_event::<PersonalStoreEvent>()
            .add_event::<ChatboxEvent>()
            .init_resource::<EguiUserTextures>()
            .init_resource::<SelectedTarget>()
            .insert_resource(data)
            .insert_resource(Config {
                filesystem,
                ..Default::default()
            })
            .insert_resource(VfsResource {
                vfs: Arc::new(VirtualFilesystem::new(vec![])),
            })
            .insert_resource(GameConnection {
                client_message_tx,
                server_message_rx: crossbeam_channel::never(),
            })
            .add_systems(Startup, load_ui_resources);
        add_artisan_for_test(&mut app);
        app.world.spawn((Window::default(), PrimaryWindow, context));
        let player = app
            .world
            .spawn((
                PlayerCharacter,
                ClientEntityName::new("Mila".into()),
                Position::new(Vec3::ZERO),
                inventory,
                skills,
            ))
            .id();
        app.insert_resource(ClientEntityList {
            player_entity: Some(player),
            ..Default::default()
        });
        Self {
            host,
            app,
            player,
            packets,
            craft_material_counts: [None; PRODUCT_MAKE_SLOTS],
        }
    }

    fn frame<const N: usize>(&mut self, events: [egui::Event; N]) -> egui::FullOutput {
        let app = &mut self.app;
        let craft_material_counts = &mut self.craft_material_counts;
        self.host.frame_with_ui(events, |port, windows, dnd| {
            app.world.insert_resource(take(port));
            app.world.insert_resource(take(windows));
            app.world.insert_resource(take(dnd));
            app.update();
            *port = app.world.remove_resource().unwrap();
            *windows = app.world.remove_resource().unwrap();
            *dnd = app.world.remove_resource().unwrap();
            *craft_material_counts = std::array::from_fn(|index| {
                port.craft
                    .slots
                    .get(&format!("artisan-mat-art-{}", index + 1))
                    .and_then(|slot| slot.quantity)
            });
        })
    }

    fn open(&mut self, request: ArtisanRequest) {
        self.app.world.send_event(request);
        self.frame([]);
        self.frame([]);
    }

    fn craft_result(&mut self, success: bool, update_items: Vec<(ItemSlot, Option<Item>)>) {
        // The game connection applies these inventory updates before the UI receives the result.
        let mut inventory = self.app.world.get_mut::<Inventory>(self.player).unwrap();
        for (slot, item) in &update_items {
            *inventory.get_item_slot_mut(*slot).unwrap() = item.clone();
        }
        self.app
            .world
            .send_event(RoseBrowserEvent(ServerMessage::CraftMakeItem {
                success,
                update_items,
                money: None,
            }));
        self.frame([]);
    }

    #[track_caller]
    fn click(&mut self, kind: Kind, id: &str) {
        let runtime = &mut self.host.runtime;
        let doc = runtime
            .visible_document(kind)
            .unwrap_or_else(|| panic!("{kind:?} is closed"));
        let pos = runtime
            .logical_box(runtime.last_view.unwrap(), doc, id)
            .unwrap_or_else(|error| panic!("{kind:?}/{id}: {error}"))
            .unwrap_or_else(|| panic!("{kind:?}/{id} is not visible"))
            .center();
        self.frame([egui::Event::PointerMoved(pos), button(pos, true)]);
        self.host.expect_hover(Some((kind, id)));
        self.frame([button(pos, false)]);
        self.frame([]);
    }

    #[track_caller]
    fn expect_no_packets(&mut self) {
        let result = self.packets.try_recv();
        assert!(
            matches!(result, Err(TryRecvError::Empty)),
            "unexpected client message: {result:?}"
        );
    }
}

#[test]
#[ignore = "requires extracted RoseBrowser assets"]
fn artisan_skill_shortcuts_craft_a_real_recipe_and_cancel_a_workshop_draft() -> anyhow::Result<()> {
    let _guard = HOST_LOCK.lock().unwrap_or_else(|err| err.into_inner());
    let (data, filesystem) = load_artisan_data()?;
    let mut skills = SkillList {
        pages: vec![SkillPage::new(1, 30)],
    };
    // Learn Clothing Craft first so opening Gem Cutting tests selection, not the default.
    let [_, craft_slot, workshop_slot] =
        [2531, 2611, 2401].map(|id| learn_job_skill(&data, &mut skills, id));
    let item = ItemReference::gem(301); // Garnet [1]
    let mut inventory = Inventory::default();
    let materials = [(61, 999), (163, 11)]; // Low Essence (refining material), Red Crystal
    let slots: [_; 2] = std::array::from_fn(|index| {
        let (number, quantity) = materials[index];
        let slot = ItemSlot::Inventory(InventoryPageType::Materials, index);
        *inventory.get_item_slot_mut(slot).unwrap() = Some(
            StackableItem::new(ItemReference::material(number), quantity)
                .unwrap()
                .into(),
        );
        slot
    });
    let mut fixture = ArtisanApp::new(data, filesystem, inventory, skills);
    let kind = Kind::Craft;
    fixture.open(ArtisanRequest::Skill(craft_slot));
    assert!(fixture.host.windows.craft_open);
    assert_eq!(fixture.host.markup(kind, "artisan-title"), "Crafting");
    let doc = fixture.host.runtime.visible_document(kind).unwrap();
    assert_eq!(
        fixture.host.runtime.context.form_value(doc, CRAFT_TYPE)?,
        "0"
    );
    fixture.expect_no_packets();

    let recipe = format!(
        "artisan-recipe-{}-{}",
        item.item_type as u8, item.item_number
    );
    fixture.click(kind, &recipe);
    assert_eq!(fixture.host.markup(kind, "artisan-item-name"), "Garnet [1]");
    let expect_craft = |request, preview, expected| {
        let (skill_slot, crafted, ingredients) = match request {
            ClientMessage::CraftSkillSuccessRateRequest {
                skill_slot,
                item,
                ingredients,
            } if preview => (skill_slot, item, ingredients),
            ClientMessage::CraftSkillMakeItem {
                skill_slot,
                item,
                ingredients,
            } if !preview => (skill_slot, item, ingredients),
            other => panic!("unexpected craft request: {other:?}"),
        };
        assert_eq!((skill_slot.0, skill_slot.1), (craft_slot.0, craft_slot.1));
        assert_eq!(crafted, item);
        assert_eq!(ingredients, expected);
    };
    expect_craft(
        fixture.packets.try_recv()?,
        true,
        [None; PRODUCT_MAKE_SLOTS],
    );
    fixture.click(kind, "artisan-make");
    fixture.expect_no_packets();

    fixture.click(kind, "artisan-inventory");
    assert!(fixture.host.windows.inventory_open);
    assert!(fixture.host.port.craft.rect("artisan-inventory").is_none());
    let bag = fixture.host.screen().min + egui::vec2(20.0, 360.0);
    for (index, source) in slots.into_iter().enumerate() {
        let target = fixture
            .host
            .port
            .craft
            .scrolled_hit_rect(&format!("artisan-mat-slot-{}", index + 1), DETAIL)
            .unwrap()
            .center();
        fixture.frame([egui::Event::PointerMoved(bag), button(bag, true)]);
        fixture.host.dnd.dragged_item = Some(DragAndDropId::Inventory(source));
        fixture.frame([egui::Event::PointerMoved(target), button(target, false)]);
        assert!(
            fixture.host.dnd.dragged_item.is_none(),
            "material drop was not accepted"
        );
    }
    let ingredients = [Some(slots[0]), Some(slots[1]), None, None, None];
    // Rate replies are untagged; the old request must finish before the staged one is sent.
    fixture.expect_no_packets();
    fixture
        .app
        .world
        .send_event(RoseBrowserEvent(ServerMessage::CraftSuccessRateReply {
            success_rate: None,
        }));
    fixture.frame([]);
    expect_craft(fixture.packets.try_recv()?, true, ingredients);
    fixture
        .app
        .world
        .send_event(RoseBrowserEvent(ServerMessage::CraftSuccessRateReply {
            success_rate: Some(72),
        }));
    fixture.frame([]);
    assert_eq!(
        fixture.host.markup(kind, "artisan-success-rate"),
        "Success: 72%"
    );
    fixture.click(kind, "artisan-make");
    expect_craft(fixture.packets.try_recv()?, false, ingredients);
    assert!(fixture.host.port.craft.rect("artisan-progress").is_some());

    let material_stack = |index: usize, quantity| {
        StackableItem::new(ItemReference::material(materials[index].0), quantity)
            .map(Item::from)
    };
    for (success, quantities) in [(true, [989, 6]), (false, [979, 1])] {
        let update_items = slots
            .into_iter()
            .zip(quantities)
            .enumerate()
            .map(|(i, (slot, quantity))| (slot, material_stack(i, quantity)))
            .collect();
        fixture.craft_result(success, update_items);
        assert_eq!(
            fixture.craft_material_counts[..2],
            quantities.map(|quantity| Some(quantity as usize))
        );
        expect_craft(fixture.packets.try_recv()?, true, ingredients);
        fixture
            .app
            .world
            .send_event(RoseBrowserEvent(ServerMessage::CraftSuccessRateReply {
                success_rate: Some(72),
            }));
        fixture.frame([]);
        fixture.click(kind, "artisan-make");
        if success {
            expect_craft(fixture.packets.try_recv()?, false, ingredients);
        } else {
            fixture.expect_no_packets();
        }
    }

    fixture.host.port.craft.ready = false;
    fixture.frame([]);
    let output = fixture.frame([]);
    for quantity in ["979", "1"] {
        assert!(output.shapes.iter().any(|shape| {
            matches!(&shape.1, egui::Shape::Text(text) if text.galley.text() == quantity && shape.0.contains(text.pos))
        }), "remaining quantity {quantity} is not visible in the egui fallback");
    }
    fixture.host.port.craft.ready = true;
    fixture.frame([]);

    // Restocking the same live stack enables another attempt without a new drop.
    *fixture
        .app
        .world
        .get_mut::<Inventory>(fixture.player)
        .unwrap()
        .get_item_slot_mut(slots[1])
        .unwrap() = material_stack(1, 5);
    fixture.frame([]);
    fixture.click(kind, "artisan-make");
    expect_craft(fixture.packets.try_recv()?, false, ingredients);
    fixture.click(kind, CLOSE);
    assert!(!fixture.host.windows.craft_open);
    fixture.craft_result(
        true,
        vec![(slots[0], material_stack(0, 969)), (slots[1], None)],
    );
    assert!(fixture.host.runtime.visible_document(kind).is_none());
    assert!(!fixture.host.port.pointer_over_ui());
    fixture.expect_no_packets();

    let shop = Kind::CraftShopSetup;
    fixture.open(ArtisanRequest::Skill(workshop_slot));
    assert_eq!(
        fixture.host.markup(shop, "artisan-title"),
        "Mila's Craft Shop"
    );
    assert_eq!(
        fixture.host.markup(shop, "artisan-shop-price-value"),
        "1000"
    );
    assert!(fixture
        .host
        .panel(shop)
        .rect("artisan-shop-price-field")
        .is_some());
    fixture.click(shop, "artisan-offer-row-2611");
    assert_eq!(
        fixture.host.markup(shop, "artisan-shop-offers-label"),
        "Crafts offered (1 / 1)"
    );
    fixture.click(shop, "artisan-shop-title-field");
    assert!(fixture.host.ctx.wants_keyboard_input());
    let open = fixture.host.rect(shop, "artisan-open-shop").center();
    fixture.click(shop, "artisan-workshop-cancel");
    fixture.frame(tap(open));
    assert!(!fixture.host.windows.craft_shop_open);
    assert!(fixture.host.runtime.visible_document(shop).is_none());
    assert!(!fixture.host.ctx.wants_keyboard_input() && !fixture.host.port.pointer_over_ui());
    fixture.expect_no_packets();

    fixture.host.port.craft.ready = false;
    fixture.host.width = 480.0;
    fixture.host.height = 360.0;
    fixture.open(ArtisanRequest::Skill(craft_slot));
    for theme in [UiTheme::Modern, UiTheme::Classic] {
        fixture
            .app
            .world
            .resource_mut::<Config>()
            .interface
            .ui_theme = theme;
        fixture.frame([]);
        let output = fixture.frame([]);
        for label in ["Crafting", "Begin Crafting"] {
            assert!(output.shapes.iter().any(|shape| {
                matches!(&shape.1, egui::Shape::Text(text) if text.galley.text() == label && shape.0.contains(text.pos))
            }), "{label} is not visible in the {theme:?} egui fallback");
        }
        assert!(fixture.host.runtime.visible_document(kind).is_none());
    }
    Ok(())
}

#[test]
#[ignore = "requires extracted RoseBrowser assets"]
fn artisan_inscribes_the_anchored_blank_stack_with_other_popups_open() -> anyhow::Result<()> {
    let _guard = HOST_LOCK.lock().unwrap_or_else(|err| err.into_inner());
    let (data, filesystem) = load_artisan_data()?;
    let blank = data
        .items
        .iter_items(ItemType::Consumable)
        .find(|&item| {
            data.items
                .get_base_item(item)
                .is_some_and(|item| item.class == ItemClass::BlankScroll)
        })
        .expect("catalogued blank scroll");
    let buff = data
        .skills
        .iter()
        .find(|skill| skill.page == 1 && data.items.find_buff_scroll(skill.id).is_some())
        .expect("job buff with a written scroll in the item catalogue");
    let buff_id = buff.id;
    let mut skills = SkillList {
        pages: vec![SkillPage::new(1, 30)],
    };
    let craft_slot = learn_job_skill(&data, &mut skills, 2611);
    let disassemble_slot = learn_job_skill(&data, &mut skills, 2621);
    let buff_slot = skills.add_skill(buff).unwrap().0;
    let mut inventory = Inventory::default();
    let used = ItemSlot::Inventory(InventoryPageType::Consumables, 4);
    let spare = ItemSlot::Inventory(InventoryPageType::Consumables, 0);
    for (slot, quantity) in [(used, 2), (spare, 9)] {
        *inventory.get_item_slot_mut(slot).unwrap() =
            Some(StackableItem::new(blank, quantity).unwrap().into());
    }
    let mut fixture = ArtisanApp::new(data, filesystem, inventory, skills);
    let scroll = Kind::InscribeScroll;
    fixture.open(ArtisanRequest::Skill(craft_slot));
    fixture.open(ArtisanRequest::BlankScroll(used));
    assert!(fixture.host.windows.craft_open && fixture.host.windows.inscribe_scroll_open);
    assert!(fixture.host.runtime.visible_document(Kind::Craft).is_some());
    assert_eq!(
        fixture.host.markup(scroll, "artisan-blank-count"),
        "Blank scrolls: 2"
    );
    fixture.expect_no_packets(); // Opening a blank scroll must not send UseItem.

    let disassemble = Kind::Disassemble;
    fixture.open(ArtisanRequest::Skill(disassemble_slot));
    assert!(fixture.host.windows.disassemble_open);
    assert_eq!(
        fixture.host.markup(disassemble, "artisan-title"),
        "Disassemble"
    );
    assert_no_legacy_controls(&mut fixture.host, disassemble);
    let covered = fixture.host.rect(scroll, TITLEBAR).center();
    let view = fixture.host.runtime.last_view.unwrap();
    assert_eq!(
        fixture.host.runtime.hit(view, covered)?.unwrap().0,
        disassemble
    );
    fixture.click(disassemble, CLOSE);
    assert!(!fixture.host.windows.disassemble_open);
    assert!(fixture.host.runtime.visible_document(disassemble).is_none());
    assert!(fixture.host.runtime.visible_document(Kind::Craft).is_some());
    assert_eq!(
        fixture.host.runtime.hit(view, covered)?,
        Some((scroll, TITLEBAR.into()))
    );
    fixture.expect_no_packets();

    fixture.click(scroll, &format!("artisan-buff-row-{}", buff_id.get()));
    assert!(fixture
        .host
        .markup(scroll, "artisan-inscribe-cost")
        .starts_with("Cost: "));
    fixture.expect_no_packets();
    fixture.click(scroll, "artisan-write");
    match fixture.packets.try_recv()? {
        ClientMessage::InscribeBuffScroll {
            item_slot,
            skill_slot,
        } => {
            assert_eq!(item_slot, used);
            assert_eq!((skill_slot.0, skill_slot.1), (buff_slot.0, buff_slot.1));
        }
        other => panic!("unexpected inscription request: {other:?}"),
    }
    {
        let mut inventory = fixture
            .app
            .world
            .get_mut::<Inventory>(fixture.player)
            .unwrap();
        assert_eq!(inventory.get_item(spare).unwrap().get_quantity(), 9);
        *inventory.get_item_slot_mut(used).unwrap() = None;
    }
    fixture.frame([]);
    assert!(!fixture.host.windows.inscribe_scroll_open);
    assert!(fixture.host.runtime.visible_document(scroll).is_none());
    assert!(fixture.host.windows.craft_open);
    assert!(fixture.host.runtime.visible_document(Kind::Craft).is_some());
    fixture.expect_no_packets();
    Ok(())
}

#[test]
#[ignore = "requires extracted RoseBrowser assets"]
fn artisan_npc_disassembles_without_the_skill_and_closes_out_of_range() -> anyhow::Result<()> {
    use rose_data::{EquipmentItem, NpcId};
    use rose_game_common::{components::Npc, messages::ClientEntityId};

    use crate::components::{ClientEntity, ClientEntityType};

    let _guard = HOST_LOCK.lock().unwrap_or_else(|err| err.into_inner());
    let (data, filesystem) = load_artisan_data()?;
    let mut equipment = data
        .items
        .iter_items(ItemType::Weapon)
        .find_map(|item| EquipmentItem::new(item, 50))
        .expect("catalogued weapon");
    equipment.has_socket = true;
    equipment.gem = 301;
    let slot = ItemSlot::Inventory(InventoryPageType::Equipment, 0);
    let mut inventory = Inventory::default();
    *inventory.get_item_slot_mut(slot).unwrap() = Some(equipment.into());
    let mut fixture = ArtisanApp::new(data, filesystem, inventory, SkillList::default());
    let npc_id = ClientEntityId(2);
    let npc = fixture
        .app
        .world
        .spawn((
            ClientEntity::new(npc_id, ClientEntityType::Npc),
            Npc::new(NpcId::new(1).unwrap(), 0),
            Position::new(Vec3::new(100.0, 0.0, 0.0)),
        ))
        .id();
    fixture
        .app
        .world
        .resource_mut::<ClientEntityList>()
        .add(npc_id, npc);
    let kind = Kind::Disassemble;
    fixture.open(ArtisanRequest::NpcDisassemble(npc));
    assert!(fixture.host.windows.disassemble_open);
    fixture.expect_no_packets();
    fixture.click(kind, "artisan-inventory");
    let target = fixture.host.rect(kind, "artisan-disassemble-slot").center();
    let bag = fixture.host.screen().min + egui::vec2(20.0, 360.0);
    fixture.frame([egui::Event::PointerMoved(bag), button(bag, true)]);
    fixture.host.dnd.dragged_item = Some(DragAndDropId::Inventory(slot));
    fixture.frame([egui::Event::PointerMoved(target), button(target, false)]);
    assert!(fixture.host.dnd.dragged_item.is_none());
    assert_eq!(
        fixture.host.markup(kind, "artisan-break-label"),
        "Extract Gem"
    );
    assert!(fixture
        .host
        .markup(kind, "artisan-disassemble-preview")
        .contains("Garnet [1]"));
    assert!(fixture
        .host
        .markup(kind, "artisan-disassemble-note")
        .contains("Zuly"));
    fixture.click(kind, "artisan-break");
    assert!(
        matches!(fixture.packets.try_recv()?, ClientMessage::CraftNpcDisassemble { npc_entity_id, item_slot }
        if npc_entity_id == npc_id && item_slot == slot)
    );

    fixture
        .app
        .world
        .entity_mut(npc)
        .insert(Position::new(Vec3::new(7000.0, 0.0, 0.0)));
    fixture.frame([]);
    assert!(!fixture.host.windows.disassemble_open);
    assert!(fixture.host.runtime.visible_document(kind).is_none());
    fixture.expect_no_packets();
    Ok(())
}

#[test]
#[ignore = "requires extracted RoseBrowser assets"]
fn artisan_visited_shop_opens_crafting_with_the_shop_catalogue() -> anyhow::Result<()> {
    use rose_game_common::{components::Money, messages::ClientEntityId};

    use crate::components::{ClientEntity, ClientEntityType, PersonalStore};

    let _guard = HOST_LOCK.lock().unwrap_or_else(|err| err.into_inner());
    let (data, filesystem) = load_artisan_data()?;
    let mut fixture = ArtisanApp::new(data, filesystem, Inventory::default(), SkillList::default());
    let id = ClientEntityId(2);
    let shop = fixture
        .app
        .world
        .spawn((
            ClientEntity::new(id, ClientEntityType::Character),
            PersonalStore::new("Gems for hire".into(), 0),
            Position::new(Vec3::new(100.0, 0.0, 0.0)),
        ))
        .id();
    fixture
        .app
        .world
        .send_event(PersonalStoreEvent::OpenEntityStore(shop));
    fixture
        .app
        .world
        .send_event(RoseBrowserEvent(ServerMessage::CraftShopInfo {
            store_entity_id: id,
            price: Money(1500),
            skill_ids: vec![SkillId::new(2611).unwrap()],
        }));
    fixture.frame([]);
    let kind = Kind::Craft;
    assert!(fixture.host.windows.craft_open);
    assert!(!fixture.host.windows.craft_shop_open);
    assert!(fixture
        .host
        .markup(kind, "artisan-craft-note")
        .contains("Gems for hire: 1,500 Zuly per attempt"));
    let recipe = format!("artisan-recipe-{}-301", ItemType::Gem as u8);
    fixture.click(kind, &recipe);
    assert!(
        matches!(fixture.packets.try_recv()?, ClientMessage::CraftShopSuccessRateRequest { store_entity_id, item, .. }
        if store_entity_id == id && item == ItemReference::gem(301))
    );
    fixture.app.world.entity_mut(shop).remove::<PersonalStore>();
    fixture.frame([]);
    assert!(!fixture.host.windows.craft_open);
    assert!(fixture.host.runtime.visible_document(kind).is_none());
    Ok(())
}
