use super::*;

const VIEWPORTS: [(UiTheme, f32, f32, f32); 3] = [
    (UiTheme::Modern, 1.0, WIDTH, REGULAR),
    (UiTheme::Modern, 2.0, 332.0, 260.0),
    (UiTheme::Classic, 2.0, 300.0, 260.0),
];

#[test]
fn personal_store_renders_the_listing_grid_and_confirmation_without_blocking_the_world() {
    let _guard = HOST_LOCK.lock().unwrap_or_else(|err| err.into_inner());
    let kind = Kind::PersonalStore;
    for (theme, dpi, width, height) in VIEWPORTS {
        let mut host = Host::new(&[Kind::PersonalStore]);
        host.port.theme = theme;
        host.dpi = dpi;
        host.width = width;
        host.height = height;
        host.frame([]);
        assert!(host.runtime.visible_document(kind).is_none());

        let panel = &mut host.port.personal_store;
        panel.visible = true;
        panel.set_text("personal-store-title", "Drops & Crafts <4 sale>");
        let empty = host.frame([]);
        let window = host.rect(kind, "personal-store-window");
        assert!(host.screen().contains_rect(window));
        assert!(has_glyphs(
            &host,
            &empty,
            host.rect(kind, "personal-store-titlebar")
        ));
        assert!(!host
            .markup(kind, "personal-store-title")
            .contains("<4 sale>"));
        let first = host.rect(kind, "personal-store-slot-1");
        let sixth = host.rect(kind, "personal-store-slot-6");
        let seventh = host.rect(kind, "personal-store-slot-7");
        near(first.width(), 40.0, "slot width");
        near(first.top(), sixth.top(), "six store columns");
        assert!(seventh.top() > sixth.top());
        for i in 1..=30 {
            assert!(host
                .panel(kind)
                .rect(&format!("personal-store-slot-{i}"))
                .is_some());
        }
        assert!(host.panel(kind).rect("personal-store-confirm").is_none());

        host.port.personal_store.set_slot(
            "personal-store-art-1",
            SlotVisual {
                sprite: Some(sprite(AMMO)),
                quantity: Some(160),
                ..Default::default()
            },
        );
        host.port
            .personal_store
            .set_text("personal-store-price-1", "30,000");
        let stocked = host.frame([]);
        let (icon, _) = atlas_quad(&stocked, AMMO);
        assert!(first.contains(icon.center()));
        assert!(has_glyphs(
            &host,
            &stocked,
            host.rect(kind, "personal-store-price-1")
        ));
        host.click(kind, "personal-store-slot-1");
        host.expect_click(None); // Item clicks are handled by the native slot input.

        host.click(kind, "personal-store-wanted");
        host.expect_click(Some((kind, "personal-store-wanted")));
        let panel = &mut host.port.personal_store;
        panel.set_class("personal-store-order", "progression-hidden", false);
        panel.set_text("personal-store-order-name", "Sell Material");
        panel.set_text("personal-store-total", "Total: 30,000 Zuly");
        let ordering = host.frame([]);
        let order = host.rect(kind, "personal-store-order");
        let confirm = host.rect(kind, "personal-store-confirm");
        assert!(window.contains_rect(order) && order.contains_rect(confirm));
        assert!(has_glyphs(&host, &ordering, confirm));
        host.click(kind, "personal-store-confirm");
        host.expect_click(Some((kind, "personal-store-confirm")));
        host.click(kind, "personal-store-cancel");
        host.expect_click(Some((kind, "personal-store-cancel")));
        host.click(kind, "personal-store-close");
        host.expect_click(Some((kind, "personal-store-close")));

        let outside = host.screen().min + egui::vec2(1.0, 1.0);
        host.frame([
            egui::Event::PointerMoved(outside),
            button(outside, true),
            button(outside, false),
        ]);
        assert!(!host.port.pointer_over_ui());
        host.expect_click(None);
        host.windows.menu_open = true;
        host.frame([]);
        assert!(host.runtime.visible_document(kind).is_none());
        host.windows.menu_open = false;
        host.frame([]);
        assert!(host.runtime.visible_document(kind).is_some());
        host.port.personal_store.visible = false;
        host.frame([egui::Event::PointerMoved(first.center())]);
        assert!(host.runtime.visible_document(kind).is_none());
    }
}

#[test]
fn npc_store_keeps_the_two_carts_and_their_actions_reachable_when_scrolling() {
    let _guard = HOST_LOCK.lock().unwrap_or_else(|err| err.into_inner());
    let kind = Kind::NpcStore;
    for (theme, dpi, width, height) in VIEWPORTS {
        let mut host = Host::new(&[Kind::NpcStore]);
        host.port.theme = theme;
        host.dpi = dpi;
        host.width = width;
        host.height = height;
        let panel = &mut host.port.npc_store;
        panel.visible = true;
        panel.set_text("npc-store-title", "NPC Store — Merchant");
        panel.set_text("npc-store-tab-0-label", "Materials");
        const STOCK: &str = "npc-store-stock-0-0";
        panel.set_structure("npc-store-stock-grid-0", format!(
            r#"<div id="{STOCK}" class="progression-slot npc-store-stock-slot"><div id="{STOCK}-art" class="progression-art"/><div id="{STOCK}-price" class="npc-store-price"/></div>"#
        ), vec![STOCK.to_owned()]);
        panel.set_slot(
            format!("{STOCK}-art"),
            SlotVisual {
                sprite: Some(sprite(BAG)),
                ..Default::default()
            },
        );
        panel.set_text(format!("{STOCK}-price"), "1,500");
        let output = host.frame([]);
        let window = host.rect(kind, "npc-store-window");
        let scroll = host.rect(kind, "npc-store-scroll");
        assert!(host.screen().contains_rect(window));
        assert!(has_glyphs(
            &host,
            &output,
            host.rect(kind, "npc-store-titlebar")
        ));
        let (icon, _) = atlas_quad(&output, BAG);
        assert!(scroll.contains(icon.center()));
        host.click(kind, STOCK);
        host.expect_click(None);
        host.click(kind, "npc-store-tab-0");
        host.expect_click(Some((kind, "npc-store-tab-0")));
        host.click(kind, "npc-store-close");
        host.expect_click(Some((kind, "npc-store-close")));

        assert!(host.panel(kind).rect("npc-store-sell-slot-12").is_some());
        let panel = &mut host.port.npc_store;
        panel.set_class("npc-store-sell", "disabled", false);
        panel.set_class("npc-store-sell-slot-1-qty", "progression-hidden", false);
        panel.set_text("npc-store-sell-slot-1-qty-label", "12");
        host.frame([]);
        let doc = host.runtime.visible_document(kind).unwrap();
        host.runtime
            .context
            .scroll_to_bottom(doc, "npc-store-scroll")
            .unwrap();
        host.runtime.context.render().unwrap();
        let output = host.frame([]);
        let sell = host.rect(kind, "npc-store-sell");
        assert!(scroll.contains_rect(sell));
        assert!(has_glyphs(&host, &output, sell));
        host.click(kind, "npc-store-sell");
        host.expect_click(Some((kind, "npc-store-sell")));
        host.port.npc_store.visible = false;
        host.frame([]);
        assert!(host.runtime.visible_document(kind).is_none());
        host.frame([]);
        assert!(!host.port.pointer_over_ui());
    }
}

const SETUP_VIEWPORTS: [(UiTheme, f32, f32, f32); 4] = [
    (UiTheme::Modern, 1.0, WIDTH, REGULAR),
    (UiTheme::Classic, 1.0, WIDTH, REGULAR),
    (UiTheme::Modern, 2.0, 300.0, 260.0),
    (UiTheme::Classic, 2.0, 260.0, 260.0),
];

fn click_at(host: &mut Host, pos: egui::Pos2, hovered: Option<(Kind, &str)>) {
    host.frame([
        egui::Event::PointerMoved(pos),
        button(pos, true),
        button(pos, false),
    ]);
    assert_eq!(host.port.pointer_over_ui(), hovered.is_some());
    host.expect_hover(hovered);
}

#[test]
fn personal_store_setup_keeps_five_columns_and_reachable_actions_when_scrolling() {
    let _guard = HOST_LOCK.lock().unwrap_or_else(|err| err.into_inner());
    let kind = Kind::PersonalStoreSetup;
    const SCROLL: &str = "store-setup-scroll";
    const LAST: &str = "store-setup-slot-30";
    for (theme, dpi, width, height) in SETUP_VIEWPORTS {
        let mut host = Host::new(&[Kind::PersonalStoreSetup]);
        host.port.theme = theme;
        host.dpi = dpi;
        host.width = width;
        host.height = height;
        host.frame([]);
        assert!(host.runtime.visible_document(kind).is_none());

        let panel = &mut host.port.personal_store_setup;
        panel.visible = true;
        panel.set_text("store-setup-title", "Mila's Personal Store");
        panel.set_text("store-setup-name-value", "Drops & Crafts <4 sale>");
        let empty = host.frame([]);
        let window = host.rect(kind, "store-setup-window");
        assert!(host.screen().contains_rect(window));
        near(window.width(), 268.0_f32.min(width - 12.0), "setup width");
        near(
            window.height(),
            410.0_f32.min(height - 12.0),
            "setup height",
        );
        assert!(has_glyphs(
            &host,
            &empty,
            host.rect(kind, "store-setup-titlebar")
        ));
        assert!(host
            .markup(kind, "store-setup-name-value")
            .contains("&lt;4 sale&gt;"));
        for id in [
            "store-setup-buy-edit",
            "store-setup-inventory",
            "store-setup-notice",
            "store-setup-offline",
            "store-setup-stop",
        ] {
            assert!(host.panel(kind).rect(id).is_none(), "{id} starts visible");
        }

        let first = host.rect(kind, "store-setup-slot-1");
        let scroll = host.rect(kind, SCROLL);
        for n in 1..=30 {
            let slot = host.rect(kind, &format!("store-setup-slot-{n}"));
            near(slot.width(), 40.0, "setup slot width");
            near(slot.height(), 40.0, "setup slot height");
            near(
                slot.left() - first.left(),
                ((n - 1) % 5) as f32 * 44.0,
                "column pitch",
            );
            near(
                slot.top() - first.top(),
                ((n - 1) / 5) as f32 * 44.0,
                "row pitch",
            );
            assert!(slot.contains_rect(host.rect(kind, &format!("store-setup-art-{n}"))));
            assert!(host
                .panel(kind)
                .rect(&format!("store-setup-price-{n}"))
                .is_none());
        }

        let panel = &mut host.port.personal_store_setup;
        panel.set_slot(
            "store-setup-art-1",
            SlotVisual {
                sprite: Some(sprite(AMMO)),
                quantity: Some(160),
                ..Default::default()
            },
        );
        panel.set_text("store-setup-price-1", "30,000");
        let stocked = host.frame([]);
        let (icon, _) = atlas_quad(&stocked, AMMO);
        let price = host.rect(kind, "store-setup-price-1");
        let count = egui::Rect::from_min_max(
            first.right_bottom() - egui::vec2(23.0, 13.0),
            first.right_bottom(),
        );
        assert!(first.contains_rect(icon));
        assert!(has_glyphs(&host, &stocked, price));
        assert!(has_glyphs(&host, &stocked, count));
        host.click(kind, "store-setup-slot-1");
        host.expect_click(None);
        click_at(
            &mut host,
            price.center(),
            Some((kind, "store-setup-slot-1")),
        );
        host.expect_click(None);
        let name_value = host.rect(kind, "store-setup-name-value");
        click_at(
            &mut host,
            name_value.center(),
            Some((kind, "store-setup-name")),
        );
        host.expect_click(None);

        if height < 410.0 {
            const PARTIAL: &str = "store-setup-slot-11";
            assert!(host.panel(kind).scrolled_hit_rect(LAST, SCROLL).is_none());
            // Place the viewport edge through the third slot row, independent of font layout.
            host.height += (host.rect(kind, PARTIAL).center().y - scroll.bottom()).round();
            host.port.personal_store_setup.set_slot(
                "store-setup-art-11",
                SlotVisual {
                    sprite: Some(sprite(BAG)),
                    ..Default::default()
                },
            );
            let output = host.frame([]);
            let (icon, clip) = atlas_quad(&output, BAG);
            near(
                clip.bottom(),
                host.rect(kind, SCROLL).bottom(),
                "setup slot scissor",
            );
            assert!(icon.top() < clip.bottom() && clip.bottom() < icon.bottom());
            let hidden = egui::pos2(icon.center().x, clip.bottom() + 2.0);
            host.frame([egui::Event::PointerMoved(hidden)]);
            assert_ne!(host.panel(kind).hovered(), Some(PARTIAL));

            let start = host.rect(kind, "store-setup-start");
            let doc = host.runtime.visible_document(kind).unwrap();
            host.runtime.context.scroll_to_bottom(doc, SCROLL).unwrap();
            host.runtime.context.render().unwrap();
            host.frame([]);
            assert!(host.rect(kind, SCROLL).contains_rect(host.rect(kind, LAST)));
            assert_eq!(host.rect(kind, "store-setup-start"), start);
            host.click(kind, LAST);
            host.expect_click(None);
        } else {
            assert!(scroll.contains_rect(host.rect(kind, LAST)));
        }

        for id in [
            "store-setup-sell",
            "store-setup-buy",
            "store-setup-reset",
            "store-setup-start",
            "store-setup-cancel",
            "store-setup-close",
        ] {
            assert!(host.screen().contains_rect(host.rect(kind, id)));
            host.click(kind, id);
            host.expect_click(Some((kind, id)));
        }
        let panel = &mut host.port.personal_store_setup;
        for id in [
            "store-setup-buy-edit",
            "store-setup-inventory",
            "store-setup-notice",
        ] {
            panel.set_class(id, "progression-hidden", false);
        }
        panel.set_text(
            "store-setup-notice",
            "The inventory slot changed. Pick the item again before opening the store.",
        );
        host.frame([]);
        assert!(host.rect(kind, "store-setup-notice").height() > 15.0);
        for id in [
            "store-setup-buy-edit",
            "store-setup-inventory",
            "store-setup-start",
        ] {
            host.click(kind, id);
            host.expect_click(Some((kind, id)));
        }

        let panel = &mut host.port.personal_store_setup;
        for id in [
            "store-setup-name-row",
            "store-setup-hint",
            "store-setup-buy-edit",
            "store-setup-inventory",
            "store-setup-reset",
            "store-setup-start",
            "store-setup-cancel",
        ] {
            panel.set_class(id, "progression-hidden", true);
        }
        for id in ["store-setup-offline", "store-setup-stop"] {
            panel.set_class(id, "progression-hidden", false);
        }
        host.frame([]);
        assert!(host.panel(kind).rect("store-setup-hint").is_none());
        for id in ["store-setup-offline", "store-setup-stop"] {
            assert!(host.screen().contains_rect(host.rect(kind, id)));
            host.click(kind, id);
            host.expect_click(Some((kind, id)));
        }
        let outside = host.screen().min + egui::vec2(1.0, 1.0);
        click_at(&mut host, outside, None);
        host.expect_click(None);
    }
}

#[test]
fn personal_store_setup_editor_and_confirmation_shield_only_the_setup_window() {
    let _guard = HOST_LOCK.lock().unwrap_or_else(|err| err.into_inner());
    let kind = Kind::PersonalStoreSetup;
    const EDITOR: &str = "store-setup-editor";
    const CONFIRMATION: &str = "store-setup-confirmation";
    for (theme, dpi, width, height) in SETUP_VIEWPORTS {
        let mut host = Host::new(&[Kind::PersonalStoreSetup]);
        host.port.theme = theme;
        host.dpi = dpi;
        host.width = width;
        host.height = height;
        host.port.personal_store_setup.visible = true;
        host.frame([]);
        assert!(host.panel(kind).rect(EDITOR).is_none());
        assert!(host.panel(kind).rect(CONFIRMATION).is_none());
        let window = host.rect(kind, "store-setup-window");
        let close = host.rect(kind, "store-setup-close");
        let covered_close = egui::pos2(close.right() - 4.0, close.center().y);
        let outside = host.screen().min + egui::vec2(1.0, 1.0);

        let panel = &mut host.port.personal_store_setup;
        panel.set_class(EDITOR, "progression-hidden", false);
        panel.set_text("store-setup-editor-item", "Copper Ore");
        panel.set_text("store-setup-editor-price-value", "30,000");
        panel.set_text("store-setup-editor-quantity-value", "12");
        panel.set_text("store-setup-editor-note", "Adjust price or quantity.");
        panel.set_text("store-setup-editor-total", "Total: 360,000 Zuly");
        panel.set_slot(
            "store-setup-editor-art",
            SlotVisual {
                sprite: Some(sprite(BAG)),
                ..Default::default()
            },
        );
        let editing = host.frame([]);
        let editor = host.rect(kind, EDITOR);
        assert!(window.contains_rect(editor));
        let (icon, _) = atlas_quad(&editing, BAG);
        assert!(host
            .rect(kind, "store-setup-editor-art")
            .contains_rect(icon));
        for field in ["store-setup-editor-price", "store-setup-editor-quantity"] {
            assert!(has_glyphs(&host, &editing, host.rect(kind, field)));
            let value = host.rect(kind, &format!("{field}-value"));
            click_at(&mut host, value.center(), Some((kind, field)));
            host.expect_click(None);
        }
        for digit in 0..=9 {
            let id = format!("store-setup-digit-{digit}");
            host.click(kind, &id);
            host.expect_click(Some((kind, &id)));
        }
        for id in [
            "store-setup-editor-del",
            "store-setup-editor-max",
            "store-setup-editor-ok",
            "store-setup-editor-cancel",
            "store-setup-editor-close",
        ] {
            assert!(editor.contains_rect(host.rect(kind, id)));
            host.click(kind, id);
            host.expect_click(Some((kind, id)));
        }
        click_at(&mut host, covered_close, Some((kind, EDITOR)));
        host.expect_click(None);
        click_at(&mut host, outside, None);
        assert!(!host.port.scene_blocked_by_ui());
        host.expect_click(None);

        let panel = &mut host.port.personal_store_setup;
        panel.set_class("store-setup-editor-price-value", "editing", true);
        panel.set_class(
            "store-setup-editor-quantity-row",
            "progression-hidden",
            true,
        );
        host.frame([]);
        assert!(host.panel(kind).rect("store-setup-editor-price").is_some());
        assert!(host
            .panel(kind)
            .rect("store-setup-editor-price-value")
            .is_none());
        assert!(host
            .panel(kind)
            .rect("store-setup-editor-quantity")
            .is_none());

        let panel = &mut host.port.personal_store_setup;
        panel.set_class(EDITOR, "progression-hidden", true);
        panel.set_class(CONFIRMATION, "progression-hidden", false);
        panel.set_text(
            "store-setup-confirmation-text",
            "Open <Mila & Co.> with 4 sales and 2 buy orders?",
        );
        panel.set_text("store-setup-confirmation-total", "Buy total: 360,000 Zuly");
        let confirming = host.frame([]);
        assert!(host.panel(kind).rect("store-setup-editor-ok").is_none());
        assert!(window.contains_rect(host.rect(kind, CONFIRMATION)));
        assert!(host
            .markup(kind, "store-setup-confirmation-text")
            .contains("&lt;Mila &amp; Co.&gt;"));
        assert!(has_glyphs(
            &host,
            &confirming,
            host.rect(kind, "store-setup-confirmation-total")
        ));
        click_at(&mut host, covered_close, Some((kind, CONFIRMATION)));
        host.expect_click(None);
        click_at(&mut host, outside, None);
        host.expect_click(None);
        for id in [
            "store-setup-confirmation-ok",
            "store-setup-confirmation-cancel",
        ] {
            host.click(kind, id);
            host.expect_click(Some((kind, id)));
        }
        host.port
            .personal_store_setup
            .set_class(CONFIRMATION, "progression-hidden", true);
        host.frame([]);
        host.click(kind, "store-setup-close");
        host.expect_click(Some((kind, "store-setup-close")));
    }
}

#[test]
fn personal_store_setup_avoids_inventory_and_stacks_above_the_expanded_map() {
    let _guard = HOST_LOCK.lock().unwrap_or_else(|err| err.into_inner());
    let kind = Kind::PersonalStoreSetup;
    let mut host = Host::new(&[Kind::Inventory, Kind::PersonalStoreSetup, Kind::Minimap]);
    host.width = 700.0;
    host.height = 600.0;
    host.port.inventory.visible = false;
    host.port.personal_store_setup.visible = true;
    host.frame([]);
    let centered = host.rect(kind, "store-setup-window");
    near(
        centered.center().x,
        host.screen().center().x,
        "default setup center x",
    );
    near(
        centered.center().y,
        host.screen().center().y,
        "default setup center y",
    );

    let inventory = &mut host.port.inventory;
    inventory.visible = true;
    inventory.set_property("inventory-placement", "left", "404dp");
    inventory.set_property("inventory-placement", "top", "90dp");
    inventory.set_property("inventory-placement", "margin-top", "0");
    host.frame([]);
    host.frame([]);
    let bag = host.rect(Kind::Inventory, "inventory-window");
    let setup = host.rect(kind, "store-setup-window");
    assert!(centered.intersects(bag));
    assert!(setup.right() < bag.left());
    assert!(host.screen().contains_rect(setup));

    host.port.minimap.visible = true;
    host.port
        .minimap
        .set_class("rose-minimap", "minimap-expanded", true);
    host.frame([]);
    assert!(host
        .rect(Kind::Minimap, "minimap-viewport")
        .contains_rect(host.rect(kind, "store-setup-buy")));
    host.click(kind, "store-setup-buy");
    host.expect_click(Some((kind, "store-setup-buy")));
}

#[test]
fn personal_store_setup_drop_prices_reorders_and_waits_for_confirmation() -> anyhow::Result<()> {
    use bevy::{
        asset::AssetPlugin,
        prelude::{AddAsset, App, Image, Startup},
        window::PrimaryWindow,
    };
    use bevy_egui::{EguiContext, EguiUserTextures};
    use rose_data::{ItemReference, StackableItem};
    use rose_file_readers::{HostFilesystemDevice, VirtualFilesystem};
    use rose_game_common::{
        components::{Inventory, InventoryPageType, ItemSlot, Money},
        messages::{client::ClientMessage, server::ServerMessage},
    };
    use std::{mem::take, path::Path, sync::Arc};

    use crate::{
        components::{
            ClientEntity, ClientEntityId, ClientEntityName, ClientEntityType, PersonalStore,
            PlayerCharacter,
        },
        events::PersonalStoreEvent,
        resources::{load_ui_resources, ClientEntityList, GameConnection, VfsResource},
        rosebrowser_features::{add_personal_store_setup_for_test, RoseBrowserEvent},
        FilesystemConfig,
    };

    fn frame<const N: usize>(
        host: &mut Host,
        app: &mut App,
        events: [egui::Event; N],
    ) -> egui::FullOutput {
        host.frame_with_ui(events, |port, windows, dnd| {
            app.world.insert_resource(take(port));
            app.world.insert_resource(take(windows));
            app.world.insert_resource(take(dnd));
            app.update();
            *port = app.world.remove_resource().unwrap();
            *windows = app.world.remove_resource().unwrap();
            *dnd = app.world.remove_resource().unwrap();
        })
    }

    fn click(host: &mut Host, app: &mut App, id: &str) {
        let pos = host.rect(Kind::PersonalStoreSetup, id).center();
        frame(
            host,
            app,
            [egui::Event::PointerMoved(pos), button(pos, true)],
        );
        frame(host, app, [button(pos, false)]);
        frame(host, app, []);
    }

    let _guard = HOST_LOCK.lock().unwrap_or_else(|err| err.into_inner());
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
    let item = (1..100)
        .map(ItemReference::material)
        .find(|reference| {
            data.items.get_base_item(*reference).is_some_and(|base| {
                base.use_restriction.can_sell() && base.use_restriction.can_drop_or_exchange()
            })
        })
        .expect("tradeable material in the shared catalog");
    let source = ItemSlot::Inventory(InventoryPageType::Materials, 0);
    let other_source = ItemSlot::Inventory(InventoryPageType::Materials, 1);
    let mut inventory = Inventory::default();
    for slot in [source, other_source] {
        *inventory.get_item_slot_mut(slot).unwrap() =
            Some(StackableItem::new(item, 10).unwrap().into());
    }
    let kind = Kind::PersonalStoreSetup;
    let mut host = Host::new(&[Kind::PersonalStoreSetup]);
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
    let (client_message_tx, mut packets) = tokio::sync::mpsc::unbounded_channel();
    let mut app = App::new();
    app.add_plugins((bevy::prelude::MinimalPlugins, AssetPlugin::default()))
        .add_asset::<Image>()
        .add_event::<RoseBrowserEvent>()
        .add_event::<PersonalStoreEvent>()
        .init_resource::<EguiUserTextures>()
        .insert_resource(State::new(AppState::Game))
        .insert_resource(data)
        .insert_resource(Config::default())
        .insert_resource(VfsResource {
            vfs: Arc::new(VirtualFilesystem::new(vec![])),
        })
        .insert_resource(GameConnection {
            client_message_tx,
            server_message_rx: crossbeam_channel::never(),
        })
        .add_systems(Startup, load_ui_resources);
    add_personal_store_setup_for_test(&mut app);
    app.world.spawn((Window::default(), PrimaryWindow, context));
    let player = app
        .world
        .spawn((
            PlayerCharacter,
            ClientEntity::new(ClientEntityId(1), ClientEntityType::Character),
            ClientEntityName::new("Vendor".into()),
            inventory,
        ))
        .id();
    app.insert_resource(ClientEntityList {
        player_entity: Some(player),
        ..Default::default()
    });
    let settings = |sell_items| {
        RoseBrowserEvent(ServerMessage::PersonalStoreSettings {
            title: "Roadside".into(),
            sell_items,
            craft_shop: None,
        })
    };
    host.windows.personal_store_setup_open = true;
    app.world.send_event(settings(vec![]));
    app.world
        .send_event(RoseBrowserEvent(ServerMessage::WishlistData {
            slots: vec![],
        }));
    frame(&mut host, &mut app, []);
    assert_eq!(
        host.markup(kind, "store-setup-title"),
        "Vendor's Personal Store"
    );

    let bag = egui::pos2(32.0, 360.0);
    frame(
        &mut host,
        &mut app,
        [egui::Event::PointerMoved(bag), button(bag, true)],
    );
    host.dnd.dragged_item = Some(DragAndDropId::Inventory(source));
    let slot = host.rect(kind, "store-setup-slot-5").center();
    frame(
        &mut host,
        &mut app,
        [egui::Event::PointerMoved(slot), button(slot, false)],
    );
    assert!(host.dnd.dragged_item.is_none());
    assert!(host.panel(kind).rect("store-setup-editor").is_some());
    frame(&mut host, &mut app, []);
    assert!(host.ctx.wants_keyboard_input());
    frame(&mut host, &mut app, [egui::Event::Text("250".into())]);
    click(&mut host, &mut app, "store-setup-editor-del");
    click(&mut host, &mut app, "store-setup-digit-4");
    // The keypad clamps to what is still in the actual stack.
    assert_eq!(host.markup(kind, "store-setup-editor-quantity-value"), "10");
    click(&mut host, &mut app, "store-setup-editor-del");
    click(&mut host, &mut app, "store-setup-editor-ok");
    assert!(host.panel(kind).rect("store-setup-editor").is_none());
    frame(&mut host, &mut app, []);
    assert_eq!(host.markup(kind, "store-setup-price-1"), "250");
    assert!(packets.try_recv().is_err());

    let from = host.rect(kind, "store-setup-slot-1").center();
    let to = host.rect(kind, "store-setup-slot-6").center();
    frame(
        &mut host,
        &mut app,
        [egui::Event::PointerMoved(from), button(from, true)],
    );
    frame(&mut host, &mut app, [egui::Event::PointerMoved(to)]);
    assert!(matches!(
        host.dnd.dragged_item,
        Some(DragAndDropId::PersonalStoreSetup)
    ));
    frame(&mut host, &mut app, [button(to, false)]);
    assert_eq!(host.markup(kind, "store-setup-price-6"), "250");
    assert_eq!(host.markup(kind, "store-setup-price-1"), "");
    click(&mut host, &mut app, "store-setup-start");
    assert!(packets.try_recv().is_err());
    click(&mut host, &mut app, "store-setup-confirmation-ok");
    let ClientMessage::PersonalStoreInstall { title, sell_items } = packets.try_recv()? else {
        panic!("expected a store install")
    };
    assert_eq!(title, "Roadside");
    assert_eq!(sell_items, [(source, 1, Money(250))]);

    app.world.send_event(settings(sell_items));
    app.world
        .entity_mut(player)
        .insert(PersonalStore::new(title, 0));
    frame(&mut host, &mut app, []);
    assert!(host.panel(kind).rect("store-setup-start").is_none());
    assert!(host.panel(kind).rect("store-setup-stop").is_some());
    click(&mut host, &mut app, "store-setup-close");
    assert!(!host.windows.personal_store_setup_open);
    assert!(host.runtime.visible_document(kind).is_none());
    assert!(
        packets.try_recv().is_err(),
        "hiding the panel does not close the active store"
    );

    // Exercise the same inventory drop in the egui fallback, without a ready RmlUi document.
    app.world.entity_mut(player).remove::<PersonalStore>();
    host.port.personal_store_setup.ready = false;
    host.windows.personal_store_setup_open = true;
    frame(&mut host, &mut app, []);
    let fallback = frame(&mut host, &mut app, []);
    assert!(host.runtime.visible_document(kind).is_none());
    let target = fallback
        .shapes
        .iter()
        .find_map(|painted| match &painted.1 {
            egui::Shape::Rect(shape)
                if shape.rect.size() == egui::vec2(40.0, 40.0)
                    && painted.0.contains(shape.rect.center()) =>
            {
                Some(shape.rect.center())
            }
            _ => None,
        })
        .expect("visible fallback item slot");
    frame(
        &mut host,
        &mut app,
        [egui::Event::PointerMoved(bag), button(bag, true)],
    );
    host.dnd.dragged_item = Some(DragAndDropId::Inventory(other_source));
    frame(
        &mut host,
        &mut app,
        [egui::Event::PointerMoved(target), button(target, false)],
    );
    assert!(host.dnd.dragged_item.is_none());
    let editor = frame(&mut host, &mut app, []);
    assert!(editor.shapes.iter().any(|painted| matches!(&painted.1,
        egui::Shape::Text(text) if text.galley.text() == "Set Price"
    )));
    assert!(packets.try_recv().is_err());
    Ok(())
}

#[cfg(feature = "packed-assets")]
#[test]
fn interaction_documents_load_from_an_encrypted_pack() {
    use rose_asset_pack::{create_pack, EncryptedAssetPack};

    let _guard = HOST_LOCK.lock().unwrap_or_else(|err| err.into_inner());
    let kinds = [
        Kind::PersonalStore,
        Kind::PersonalStoreSetup,
        Kind::NpcStore,
        Kind::Bank,
        Kind::Conversation,
        Kind::Craft,
        Kind::CraftShopSetup,
        Kind::InscribeScroll,
        Kind::Disassemble,
    ];
    let mut assets = BTreeMap::new();
    for asset in [CLASSIC_STYLE, BUNDLED_FONT]
        .into_iter()
        .chain(kinds.into_iter().flat_map(|kind| {
            let (_, document, styles) = kind.template();
            std::iter::once(document).chain(styles.iter().copied())
        }))
    {
        assets.insert(
            format!("{}/{}", crate::asset_source::NATIVE_PREFIX, asset.path),
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("src")
                .join(asset.path),
        );
    }
    let path = std::env::temp_dir().join(format!(
        "rose-shop-test-{:016x}.rpak",
        rand::random::<u64>()
    ));
    let key = [0x42; 32];
    create_pack(&path, &key, assets.into_iter().collect()).unwrap();
    let pack = EncryptedAssetPack::open(&path, &key).unwrap();
    let vfs = VirtualFilesystem::new(vec![Box::new(pack)]);
    let read = |asset: Asset| asset.read_packed(&vfs);
    let mut context = create_context(&read, false).unwrap();
    for kind in kinds {
        let doc = Document::load(&mut context, kind, &read).unwrap();
        context.show(doc.id).unwrap();
        context.update().unwrap();
        context.render().unwrap();
        assert!(context
            .element_box(doc.id, kind.popup().unwrap().title)
            .unwrap()
            .is_some());
        context.close_document(doc.id).unwrap();
    }
    drop(vfs);
    std::fs::remove_file(path).unwrap();
}
