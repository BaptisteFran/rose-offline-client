use super::*;

fn scroll_to_end(host: &mut Host, kind: Kind, id: &str) {
    let doc = host.runtime.visible_document(kind).unwrap();
    host.runtime.context.scroll_to_bottom(doc, id).unwrap();
    host.runtime.context.render().unwrap();
    host.frame([]);
}

#[test]
fn npc_conversation_wraps_and_scrolls_without_capturing_the_world() {
    let _guard = HOST_LOCK.lock().unwrap_or_else(|err| err.into_inner());
    let kind = Kind::Conversation;
    for (theme, dpi, width, height) in [
        (UiTheme::Modern, 1.0, WIDTH, REGULAR),
        (UiTheme::Classic, 2.0, 340.0, 290.0),
    ] {
        let mut host = Host::new(&[Kind::Conversation]);
        host.port.theme = theme;
        host.dpi = dpi;
        host.width = width;
        host.height = height;
        let outside = host.screen().left_top() + egui::vec2(2.0, 2.0);
        assert!(!host.port.conversation.visible);
        let panel = &mut host.port.conversation;
        panel.visible = true;
        panel.set_text("npc-chat-title", "Mildun & Co.");
        panel.set_class("npc-chat-message", "progression-hidden", false);
        panel.set_markup(
            "npc-chat-message",
            "I always have the best stuff in the world.",
        );
        host.ctx.data_mut(|data| {
            data.insert_temp(egui::Id::new("rose_npc_conversation_open"), true);
        });
        host.frame([egui::Event::PointerMoved(outside)]);
        assert!(!host.port.native_pointer_blocked());
        assert!(!host.port.pointer_over_ui());
        assert_eq!(host.markup(kind, "npc-chat-title"), "Mildun &amp; Co.");
        let compact = host.rect(kind, "npc-chat-window");
        assert!(host.screen().contains_rect(compact));
        assert!(compact.height() < height * 0.68);
        host.click(kind, "npc-chat-end");
        host.expect_click(Some((kind, "npc-chat-end")));

        let mut replies = String::new();
        for i in 0..24 {
            use std::fmt::Write;
            write!(replies, "<button id=\"npc-chat-reply-{i}\" class=\"npc-chat-reply\"><span>{}. I would like to know more about the Ferrell Guild and its most experienced traveling merchants.</span></button>", i + 1).unwrap();
        }
        host.port
            .conversation
            .set_markup("npc-chat-replies", replies);
        host.frame([]);
        assert!(host
            .screen()
            .contains_rect(host.rect(kind, "npc-chat-window")));
        let view = host.runtime.last_view.unwrap();
        let doc = host.runtime.visible_document(kind).unwrap();
        let first = host
            .runtime
            .logical_box(view, doc, "npc-chat-reply-0")
            .unwrap()
            .unwrap();
        let visible = first.intersect(host.rect(kind, "npc-chat-scroll"));
        assert!(visible.is_positive());
        assert!(first.height() > if theme == UiTheme::Modern { 44.0 } else { 24.0 });
        let pos = visible.center();
        host.frame([
            egui::Event::PointerMoved(pos),
            button(pos, true),
            button(pos, false),
        ]);
        host.expect_hover(Some((kind, "npc-chat-reply-0")));
        host.expect_click(Some((kind, "npc-chat-reply-0")));
        assert!(!host
            .rect(kind, "npc-chat-scroll")
            .contains(host.rect(kind, "npc-chat-end").center()));
        let end_before = host.rect(kind, "npc-chat-end").top();
        host.frame([
            egui::Event::PointerMoved(host.rect(kind, "npc-chat-scroll").center()),
            egui::Event::Scroll(egui::vec2(0.0, -320.0)),
        ]);
        assert!(host.rect(kind, "npc-chat-end").top() < end_before);
        scroll_to_end(&mut host, kind, "npc-chat-scroll");
        assert!(host
            .rect(kind, "npc-chat-scroll")
            .contains(host.rect(kind, "npc-chat-end").center()));
        host.click(kind, "npc-chat-end");
        host.expect_click(Some((kind, "npc-chat-end")));
        host.click(kind, "npc-chat-close");
        host.expect_click(Some((kind, "npc-chat-close")));
        host.port.conversation.visible = false;
        host.ctx.data_mut(|data| {
            data.insert_temp(egui::Id::new("rose_npc_conversation_open"), false);
        });
        host.frame([]);
        assert!(host.runtime.visible_document(kind).is_none());
        host.frame([egui::Event::PointerMoved(pos)]);
        assert!(!host.port.pointer_over_ui());
    }
}

#[test]
fn bank_keeps_eight_columns_and_an_amount_card_with_local_hit_testing() {
    let _guard = HOST_LOCK.lock().unwrap_or_else(|err| err.into_inner());
    let kind = Kind::Bank;
    for (theme, dpi, width, height) in [
        (UiTheme::Modern, 1.0, WIDTH, REGULAR),
        (UiTheme::Classic, 2.0, 340.0, 290.0),
    ] {
        let mut host = Host::new(&[Kind::Bank]);
        host.port.theme = theme;
        host.dpi = dpi;
        host.width = width;
        host.height = height;
        let panel = &mut host.port.bank;
        panel.visible = true;
        panel.set_text("bank-balance", "9 263 344 777");
        panel.set_slot(
            "bank-art-1",
            SlotVisual {
                sprite: Some(sprite(BAG)),
                quantity: Some(55),
                ..Default::default()
            },
        );
        host.frame([]);
        let window = host.rect(kind, "bank-window");
        assert!(host.screen().contains_rect(window));
        assert!(host.panel(kind).rect("bank-amount").is_none());
        assert_eq!(host.markup(kind, "bank-balance"), "9 263 344 777");
        assert!(host.markup(kind, "bank-art-1").contains(">55<"));
        let scroll = host.rect(kind, "bank-scroll");
        let first = host.rect(kind, "bank-slot-1");
        for index in 2..=8 {
            let slot = host.rect(kind, &format!("bank-slot-{index}"));
            assert_eq!(slot.top(), first.top());
            assert!(slot.left() > first.right() && slot.right() <= scroll.right());
        }
        assert!(host.rect(kind, "bank-slot-9").top() > first.bottom());
        for id in [
            "bank-tab-4",
            "bank-sort",
            "bank-deposit",
            "bank-withdraw",
            "bank-done",
        ] {
            assert!(window.contains_rect(host.rect(kind, id)));
            host.click(kind, id);
            host.expect_click(Some((kind, id)));
        }
        if !scroll.contains(host.rect(kind, "bank-slot-40").center()) {
            scroll_to_end(&mut host, kind, "bank-scroll");
        }
        let slot = host.rect(kind, "bank-slot-40").center();
        assert!(scroll.contains(slot));
        host.frame([
            egui::Event::PointerMoved(slot),
            button(slot, true),
            button(slot, false),
        ]);
        host.expect_hover(Some((kind, "bank-slot-40")));
        host.expect_click(None); // Item slots are handled by the native drag widget.

        let doc = &mut host.port.bank;
        doc.set_class("bank-amount", "progression-hidden", false);
        doc.set_text("bank-amount-title", "Deposit Money");
        host.frame([]);
        let covered = host.rect(kind, "bank-tab-4").center();
        host.frame([
            egui::Event::PointerMoved(covered),
            button(covered, true),
            button(covered, false),
        ]);
        assert!(host.port.pointer_over_ui());
        host.expect_click(None);
        assert!(window.contains_rect(host.rect(kind, "bank-amount-field")));
        host.click(kind, "bank-digit-7");
        host.expect_click(Some((kind, "bank-digit-7")));
        host.click(kind, "bank-amount-cancel");
        host.expect_click(Some((kind, "bank-amount-cancel")));
        let outside = host.screen().left_top() + egui::vec2(2.0, 2.0);
        host.frame([
            egui::Event::PointerMoved(outside),
            button(outside, true),
            button(outside, false),
        ]);
        assert!(!host.port.pointer_over_ui());
        host.expect_click(None);
        host.port.bank.visible = false;
        host.frame([]);
        host.frame([egui::Event::PointerMoved(covered)]);
        assert!(!host.port.pointer_over_ui());
    }
}

#[test]
fn bank_transfers_whole_stacks_and_checks_live_money() -> anyhow::Result<()> {
    use std::{mem::take, path::Path, sync::Arc};

    use bevy::{
        asset::AssetPlugin,
        prelude::{AddAsset, App, Image, MinimalPlugins, Startup, Vec3},
        window::PrimaryWindow,
    };
    use bevy_egui::{EguiContext, EguiUserTextures};
    use rose_data::{ItemReference, StackableItem};
    use rose_file_readers::{HostFilesystemDevice, VirtualFilesystem};
    use rose_game_common::{
        components::{Equipment, Inventory, InventoryPageType, ItemSlot, Money},
        messages::{client::ClientMessage, server::ServerMessage, ClientEntityId},
    };

    use crate::{
        components::{Bank, Cooldowns, PlayerCharacter, Position},
        events::{BankEvent, PlayerCommandEvent},
        resources::{load_ui_resources, ClientEntityList, GameConnection, VfsResource},
        rosebrowser_features::{character_preview::CharacterPreviewEvent, RoseBrowserEvent},
        ui::{ui_bank_system, ui_inventory_system},
        FilesystemConfig,
    };

    fn frame<const N: usize>(host: &mut Host, app: &mut App, events: [egui::Event; N]) {
        let _ = host.frame_with_ui(events, |port, windows, dnd| {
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
        let pos = host.rect(Kind::Bank, id).center();
        frame(
            host,
            app,
            [egui::Event::PointerMoved(pos), button(pos, true)],
        );
        frame(host, app, [button(pos, false)]);
        frame(host, app, []);
    }

    let _guard = HOST_LOCK.lock().unwrap_or_else(|err| err.into_inner());
    let mut host = Host::new(&[Kind::Bank, Kind::Inventory]);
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
    let mut egui_context = EguiContext::default();
    *egui_context.get_mut() = host.ctx.clone();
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
    let (client_message_tx, mut outgoing) = tokio::sync::mpsc::unbounded_channel();
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, AssetPlugin::default()))
        .add_asset::<Image>()
        .add_event::<BankEvent>()
        .add_event::<RoseBrowserEvent>()
        .add_event::<PlayerCommandEvent>()
        .add_event::<CharacterPreviewEvent>()
        .init_resource::<EguiUserTextures>()
        .insert_resource(data)
        .insert_resource(Config::default())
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
            (ui_bank_system, ui_inventory_system.after(ui_bank_system)),
        );
    app.world
        .spawn((Window::default(), PrimaryWindow, egui_context));
    let player = app
        .world
        .spawn((
            PlayerCharacter,
            Position::new(Vec3::ZERO),
            Equipment::default(),
            Cooldowns::default(),
            Inventory {
                money: Money(9_007_199_254_740_999),
                ..Default::default()
            },
            Bank {
                slots: vec![None; 200],
            },
        ))
        .id();
    let npc_id = ClientEntityId(2);
    let npc = app.world.spawn(Position::new(Vec3::ZERO)).id();
    let mut entities = ClientEntityList::default();
    entities.add(npc_id, npc);
    app.insert_resource(entities);

    app.world.send_event(BankEvent::OpenBankFromClientEntity {
        client_entity_id: npc_id,
    });
    frame(&mut host, &mut app, []);
    assert!(matches!(outgoing.try_recv()?, ClientMessage::BankOpen));
    assert!(!host.windows.bank_open);
    app.world
        .send_event(RoseBrowserEvent(ServerMessage::BankSetItems {
            items: vec![],
            money: Money(80),
        }));
    app.world.send_event(BankEvent::Show);
    frame(&mut host, &mut app, []);
    assert!(host.windows.bank_open && host.windows.inventory_open);
    assert_eq!(host.markup(Kind::Bank, "bank-balance"), "80");

    let stack = StackableItem::new(ItemReference::material(1), 42).unwrap();
    app.world.get_mut::<Bank>(player).unwrap().slots[0] = Some(stack.clone().into());
    app.world
        .get_mut::<Inventory>(player)
        .unwrap()
        .materials
        .slots[0] = Some(stack.into());
    for theme in [UiTheme::Modern, UiTheme::Classic] {
        host.port.theme = theme;
        frame(&mut host, &mut app, []);
        let material = host
            .rect(Kind::Inventory, "inventory-avatar-tab-material")
            .center();
        frame(
            &mut host,
            &mut app,
            [egui::Event::PointerMoved(material), button(material, true)],
        );
        frame(&mut host, &mut app, [button(material, false)]);
        frame(&mut host, &mut app, []);
        for (kind, id) in [
            (Kind::Bank, "bank-slot-1"),
            (Kind::Inventory, "inventory-slot-61"),
        ] {
            let pos = host.rect(kind, id).center();
            let secondary = |pressed| egui::Event::PointerButton {
                pos,
                pressed,
                button: egui::PointerButton::Secondary,
                modifiers: egui::Modifiers::CTRL,
            };
            frame(
                &mut host,
                &mut app,
                [egui::Event::PointerMoved(pos), secondary(true)],
            );
            frame(&mut host, &mut app, [secondary(false)]);
            assert!(
                match (kind, outgoing.try_recv()?) {
                    (
                        Kind::Bank,
                        ClientMessage::BankWithdrawItem {
                            bank_slot: 0,
                            item,
                            is_premium: false,
                        },
                    ) => item.get_quantity() == 42,
                    (
                        Kind::Inventory,
                        ClientMessage::BankDepositItem {
                            item_slot: ItemSlot::Inventory(InventoryPageType::Materials, 0),
                            item,
                            is_premium: false,
                        },
                    ) => item.get_quantity() == 42,
                    _ => false,
                },
                "{theme:?} {id}"
            );
            assert!(host.panel(Kind::Bank).rect("bank-amount").is_none());
            assert!(!host.dnd.transfer_in_progress());
            assert!(outgoing.try_recv().is_err());
        }
    }

    click(&mut host, &mut app, "bank-deposit");
    assert_eq!(
        host.markup(Kind::Bank, "bank-amount-title"),
        "Deposit Money"
    );
    click(&mut host, &mut app, "bank-amount-max");
    assert_eq!(
        host.markup(Kind::Bank, "bank-amount-value"),
        "9007199254740999"
    );
    assert!(outgoing.try_recv().is_err());
    app.world.get_mut::<Inventory>(player).unwrap().money = Money(50);
    frame(&mut host, &mut app, []);
    click(&mut host, &mut app, "bank-amount-ok");
    assert!(outgoing.try_recv().is_err());
    assert!(host.panel(Kind::Bank).rect("bank-amount").is_some());
    click(&mut host, &mut app, "bank-amount-max");
    click(&mut host, &mut app, "bank-amount-ok");
    assert!(matches!(
        outgoing.try_recv()?,
        ClientMessage::BankDepositMoney { money: Money(50) }
    ));
    assert!(host.panel(Kind::Bank).rect("bank-amount").is_none());

    click(&mut host, &mut app, "bank-withdraw");
    frame(&mut host, &mut app, []);
    assert!(host.ctx.wants_keyboard_input());
    app.world.get_mut::<Position>(player).unwrap().position.x = 1_100.0;
    frame(&mut host, &mut app, []);
    assert!(!host.windows.bank_open);
    assert!(host.runtime.visible_document(Kind::Bank).is_none());
    assert!(!host.ctx.wants_keyboard_input());
    app.world.send_event(BankEvent::Show);
    frame(&mut host, &mut app, []);
    assert!(!host.windows.bank_open);
    assert!(outgoing.try_recv().is_err());
    Ok(())
}
