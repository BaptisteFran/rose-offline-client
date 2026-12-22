use std::{
    sync::Mutex,
    time::{Duration, Instant},
};

use super::*;
use crate::{rmlui::BuffVisual, ui::DragAndDropId};

mod achievement_titles;
mod artisan;
mod arua;
mod chat;
mod conversation_and_bank;
mod extra_windows;
mod gameplay_panels;
mod message_box;
mod progression;
mod progression_actions;
mod respawn;
mod settings;
mod stores;

static HOST_LOCK: Mutex<()> = Mutex::new(());

#[test]
fn embedded_ui_assets_pass_headless_check() {
    let _guard = HOST_LOCK.lock().unwrap_or_else(|err| err.into_inner());
    check_assets(&Asset::read_embedded).expect("verify embedded RmlUi fixtures");
}

#[test]
fn generated_texture_preserves_glyph_coverage_for_egui_upload() {
    let image = generated_texture_image(
        [3, 1],
        &[0, 0, 0, 0, 128, 128, 128, 128, 255, 255, 255, 255],
    );
    assert_eq!(image.size, [3, 1]);
    // The pinned bevy_egui backend uploads straight alpha and multiplies it in the shader.
    let upload: Vec<_> = image
        .pixels
        .iter()
        .map(egui::Color32::to_srgba_unmultiplied)
        .collect();
    assert_eq!(
        upload,
        [[0, 0, 0, 0], [255, 255, 255, 128], [255, 255, 255, 255]]
    );
}

#[cfg(feature = "packed-assets")]
#[test]
fn packed_ui_check_requires_atlas_in_vfs() {
    let vfs = VirtualFilesystem::new(vec![]);
    let error = check_pack_assets(&vfs).expect_err("empty VFS must not use embedded fixtures");
    assert!(
        error
            .to_string()
            .contains("rmlui/documents/hud_menu_atlas.tga"),
        "{error:#}"
    );
}

const REGULAR: f32 = 900.0;
const SHORT: f32 = 400.0;
const WIDTH: f32 = 1440.0;
const ATLAS: egui::TextureId = egui::TextureId::User(42);
const ATLAS_SIZE: [f32; 2] = [256.0, 128.0];
const AMMO: [f32; 2] = [8.0, 8.0];
const BUFF: [f32; 2] = [48.0, 16.0];
const BAG: [f32; 2] = [88.0, 24.0];
const QUICK: [f32; 2] = [128.0, 32.0];
const QUICK2: [f32; 2] = [168.0, 48.0];
const SLOT: &str = "inventory-slot-1";
const TITLE: &str = "inventory-titlebar";
const CLOSE: &str = "inventory-close";
const LOCK: &str = "quickbar-lock";

fn sprite([x, y]: [f32; 2]) -> UiSprite {
    let [w, h] = ATLAS_SIZE;
    UiSprite {
        texture_id: ATLAS,
        uv: egui::Rect::from_min_max(
            egui::pos2((x + 0.5) / w, (y + 0.5) / h),
            egui::pos2((x + 31.5) / w, (y + 31.5) / h),
        ),
        width: 32.0,
        height: 32.0,
    }
}

fn button(pos: egui::Pos2, pressed: bool) -> egui::Event {
    egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    }
}

struct Host {
    kinds: &'static [Kind],
    runtime: Runtime,
    port: RmlUiPort,
    ctx: egui::Context,
    texture: UiTexture,
    width: f32,
    height: f32,
    dpi: f32,
    windows: UiStateWindows,
    dnd: UiStateDragAndDrop,
    native_cover: Option<egui::Rect>,
    pointer_available: bool,
}

impl Host {
    fn new(kinds: &'static [Kind]) -> Self {
        let runtime = Runtime::new(kinds, Box::new(Asset::read_embedded))
            .expect("start the real RmlUi host offline");
        let mut port = RmlUiPort::default();
        for &kind in kinds {
            let panel = kind.panel(&mut port);
            panel.ready = true;
            panel.visible = kind.popup().is_none()
                && !matches!(
                    kind,
                    Kind::Chat
                        | Kind::Minimap
                        | Kind::SystemMenu
                        | Kind::MessageBox
                        | Kind::Respawn
                );
        }
        port.inventory
            .set_class("inventory-window", "inv-hidden", false);
        Self {
            kinds,
            runtime,
            port,
            ctx: egui::Context::default(),
            texture: UiTexture {
                handle: Default::default(),
                texture_id: ATLAS,
                size: Some(bevy::math::Vec2::from_array(ATLAS_SIZE)),
            },
            width: WIDTH,
            height: REGULAR,
            dpi: 1.0,
            windows: UiStateWindows::default(),
            dnd: UiStateDragAndDrop::default(),
            native_cover: None,
            pointer_available: true,
        }
    }

    fn screen(&self) -> egui::Rect {
        // A nonzero origin catches missing translations in both hit tests and meshes.
        egui::Rect::from_min_size(egui::pos2(16.0, 24.0), egui::vec2(self.width, self.height))
    }

    fn frame<const N: usize>(&mut self, events: [egui::Event; N]) -> egui::FullOutput {
        self.frame_with_ui(events, |_, _, _| {})
    }

    fn frame_with_ui<const N: usize>(
        &mut self,
        events: [egui::Event; N],
        draw_ui: impl FnOnce(&mut RmlUiPort, &mut UiStateWindows, &mut UiStateDragAndDrop),
    ) -> egui::FullOutput {
        let input = egui::RawInput {
            screen_rect: Some(self.screen()),
            pixels_per_point: Some(self.dpi),
            events: events.into(),
            ..Default::default()
        };
        self.ctx.run(input, |ctx| {
            let blocked = native_ui_blocks_rml_pointer(ctx, &self.windows, &self.dnd, &self.port);
            let layer = PointerLayer::choose(&self.port, self.pointer_available, blocked);
            self.runtime
                .prepare_input(ctx, &mut self.port, layer)
                .unwrap_or_else(|err| panic!("prepare input at {}×: {err:#}", self.dpi));
            if let Some(rect) = self.native_cover {
                egui::Area::new(egui::Id::new("smoke-native-cover"))
                    .order(egui::Order::Middle)
                    .movable(false)
                    .fixed_pos(rect.min)
                    .show(ctx, |ui| {
                        ui.allocate_exact_size(rect.size(), egui::Sense::click())
                    });
            }
            draw_ui(&mut self.port, &mut self.windows, &mut self.dnd);
            let blocked = native_ui_blocks_rml_pointer(ctx, &self.windows, &self.dnd, &self.port)
                || self.dnd.dragged_item.is_some();
            let layer = PointerLayer::choose(&self.port, self.pointer_available, blocked);
            self.runtime
                .present(
                    ctx,
                    std::iter::once(&self.texture),
                    &mut self.port,
                    layer,
                    self.windows.menu_open,
                )
                .unwrap_or_else(|err| {
                    panic!("present at {}× (height {}): {err:#}", self.dpi, self.height)
                });
        })
    }

    fn panel(&self, kind: Kind) -> &Panel {
        match kind {
            Kind::Hud => &self.port.hud,
            Kind::Quickbars => &self.port.quickbars,
            Kind::Minimap => &self.port.minimap,
            Kind::Chat => &self.port.chat,
            Kind::Inventory => &self.port.inventory,
            Kind::CharacterInfo => &self.port.character_info,
            Kind::AchievementTitles => &self.port.achievement_titles,
            Kind::Skills => &self.port.skills,
            Kind::SkillTree => &self.port.skill_tree,
            Kind::Quests => &self.port.quest_list,
            Kind::Pets => &self.port.pets,
            Kind::EventCalendar => &self.port.event_calendar,
            Kind::Roulette => &self.port.roulette,
            Kind::DungeonFinder => &self.port.dungeon_finder,
            Kind::DungeonLeaderboard => &self.port.dungeon_leaderboard,
            Kind::CharacterPreview => &self.port.character_preview,
            Kind::Clan => &self.port.clan,
            Kind::Friends => &self.port.friends,
            Kind::ItemMall => &self.port.item_mall,
            Kind::PersonalStore => &self.port.personal_store,
            Kind::PersonalStoreSetup => &self.port.personal_store_setup,
            Kind::Craft => &self.port.craft,
            Kind::CraftShopSetup => &self.port.craft_shop_setup,
            Kind::InscribeScroll => &self.port.inscribe_scroll,
            Kind::Disassemble => &self.port.disassemble,
            Kind::NpcStore => &self.port.npc_store,
            Kind::Bank => &self.port.bank,
            Kind::Conversation => &self.port.conversation,
            Kind::Help => &self.port.help,
            Kind::AdminPanel => &self.port.admin_panel,
            Kind::AruaGuide => &self.port.arua_guide,
            Kind::AruaCatalog => &self.port.arua_catalog,
            Kind::Respawn => &self.port.respawn,
            Kind::Menu => &self.port.menu,
            Kind::Settings => &self.port.settings,
            Kind::SystemMenu => &self.port.system_menu,
            Kind::MessageBox => &self.port.message_box,
            Kind::Login => &self.port.login,
            Kind::ServerSelect => &self.port.server_select,
            Kind::Characters => &self.port.characters,
        }
    }

    fn rect(&self, kind: Kind, id: &str) -> egui::Rect {
        self.panel(kind).rect(id).unwrap_or_else(|| {
            panic!(
                "missing {kind:?} box for {id} at {}× (height {})",
                self.dpi, self.height
            )
        })
    }

    fn markup(&mut self, kind: Kind, id: &str) -> String {
        let doc = self
            .runtime
            .documents
            .iter()
            .find(|doc| doc.kind == kind)
            .unwrap()
            .id;
        self.runtime
            .context
            .inner_rml(doc, id)
            .unwrap_or_else(|err| panic!("{id}: {err}"))
    }

    fn expect_hover(&self, expected: Option<(Kind, &str)>) {
        for &kind in self.kinds {
            let id = expected.filter(|(doc, _)| *doc == kind).map(|(_, id)| id);
            assert_eq!(self.panel(kind).hovered(), id, "{kind:?} hover");
        }
    }

    fn expect_click(&mut self, expected: Option<(Kind, &str)>) {
        for &kind in self.kinds {
            let id = expected.filter(|(doc, _)| *doc == kind).map(|(_, id)| id);
            let clicks = kind.panel(&mut self.port).take_clicks();
            let ids: Vec<_> = clicks.iter().map(String::as_str).collect();
            assert_eq!(ids.as_slice(), id.as_slice(), "{kind:?} activations");
        }
    }

    fn click(&mut self, kind: Kind, id: &str) {
        let pos = self.rect(kind, id).center();
        self.frame([
            egui::Event::PointerMoved(pos),
            button(pos, true),
            button(pos, false),
        ]);
        assert!(self.port.pointer_over_ui(), "{id} did not own the pointer");
        self.expect_hover(Some((kind, id)));
    }
}

#[test]
fn desktop_system_menu_uses_both_themes_and_blocks_click_through() {
    let _guard = HOST_LOCK.lock().unwrap_or_else(|err| err.into_inner());
    use Kind::SystemMenu;

    for (theme, dpi, height, button_height) in [
        (UiTheme::Modern, 1.0, REGULAR, 44.0),
        (UiTheme::Modern, 2.0, SHORT, 44.0),
        (UiTheme::Classic, 2.0, SHORT, 24.0),
    ] {
        let mut host = Host::new(GAME_DOCUMENTS);
        host.port.theme = theme;
        host.dpi = dpi;
        host.height = height;
        host.frame([]);
        assert!(host.runtime.visible_document(SystemMenu).is_none());
        let launcher = host.rect(Kind::Menu, "hud-menu-toggle").center();
        host.frame([egui::Event::PointerMoved(launcher), button(launcher, true)]);

        host.windows.exit_open = true;
        host.port.system_menu.visible = true;
        let output = host.frame([button(launcher, false)]);
        host.expect_click(None);
        let window = host.rect(SystemMenu, "system-menu-window");
        let screen = host.screen();
        assert!(screen.contains(window.min) && screen.contains(window.max));
        near(window.center().x, screen.center().x, "system menu center x");
        near(window.center().y, screen.center().y, "system menu center y");

        for id in [
            "system-menu-options",
            "system-menu-support",
            "system-menu-character-select",
            "system-menu-logout",
        ] {
            let row = host.rect(SystemMenu, id);
            assert!(window.contains(row.min) && window.contains(row.max));
            near(row.height(), button_height, id);
            assert!(has_glyphs(&host, &output, row), "{id} label did not render");
            host.click(SystemMenu, id);
            host.expect_click(Some((SystemMenu, id)));
        }
        host.click(SystemMenu, "system-menu-close");
        host.expect_click(Some((SystemMenu, "system-menu-close")));
        host.frame([
            egui::Event::PointerMoved(launcher),
            button(launcher, true),
            button(launcher, false),
        ]);
        assert!(host.port.pointer_over_ui());
        host.expect_hover(Some((SystemMenu, "system-menu-backdrop")));
        host.expect_click(None);

        host.windows.exit_open = false;
        host.port.system_menu.visible = false;
        host.frame([]);
        assert!(host.runtime.visible_document(SystemMenu).is_none());
        host.click(Kind::Menu, "hud-menu-toggle");
        host.expect_click(Some((Kind::Menu, "hud-menu-toggle")));
    }
}

fn near(actual: f32, expected: f32, label: &str) {
    // RmlUi snaps draws and scissor coordinates to framebuffer pixels.
    assert!(
        (actual - expected).abs() <= 1.0,
        "{label}: expected {expected}, got {actual}"
    );
}

fn atlas_quad(output: &egui::FullOutput, cell: [f32; 2]) -> (egui::Rect, egui::Rect) {
    let expected_uv = sprite(cell).uv;
    output
        .shapes
        .iter()
        .find_map(|egui::epaint::ClippedShape(clip, shape)| {
            let egui::Shape::Mesh(mesh) = shape else {
                return None;
            };
            if mesh.texture_id != ATLAS {
                return None;
            }
            let mut uv = egui::Rect::NOTHING;
            for vertex in &mesh.vertices {
                uv.extend_with(vertex.uv);
            }
            // The half-texel coordinates are exact for this power-of-two atlas.
            (uv == expected_uv).then(|| {
                assert!(mesh.is_valid() && !mesh.indices.is_empty());
                let quad = mesh.calc_bounds();
                for (pos, uv) in [(quad.min, uv.min), (quad.max, uv.max)] {
                    assert!(
                        mesh.vertices.iter().any(|v| v.pos == pos && v.uv == uv),
                        "flipped atlas UVs for cell {cell:?}"
                    );
                }
                (quad, *clip)
            })
        })
        .unwrap_or_else(|| panic!("no egui mesh with the half-texel UVs for atlas cell {cell:?}"))
}

fn has_glyphs(host: &Host, output: &egui::FullOutput, rect: egui::Rect) -> bool {
    output
        .shapes
        .iter()
        .any(|egui::epaint::ClippedShape(clip, shape)| {
            let egui::Shape::Mesh(mesh) = shape else {
                return false;
            };
            let rect = rect.intersect(*clip);
            rect.is_positive()
                && host
                    .runtime
                    .compositor
                    .generated
                    .values()
                    .any(|atlas| atlas.id() == mesh.texture_id)
                && mesh.vertices.iter().any(|vertex| rect.contains(vertex.pos))
        })
}

fn has_untextured_color(output: &egui::FullOutput, rect: egui::Rect, color: egui::Color32) -> bool {
    output
        .shapes
        .iter()
        .any(|egui::epaint::ClippedShape(clip, shape)| {
            let egui::Shape::Mesh(mesh) = shape else {
                return false;
            };
            let visible = rect.intersect(*clip);
            mesh.texture_id == egui::TextureId::default()
                && mesh
                    .vertices
                    .iter()
                    .any(|vertex| vertex.color == color && visible.contains(vertex.pos))
        })
}

fn surface_alpha_at(output: &egui::FullOutput, point: egui::Pos2) -> f32 {
    let cross = |a: egui::Vec2, b: egui::Vec2| a.x * b.y - a.y * b.x;
    output
        .shapes
        .iter()
        .filter_map(|egui::epaint::ClippedShape(clip, shape)| {
            let egui::Shape::Mesh(mesh) = shape else {
                return None;
            };
            if mesh.texture_id != egui::TextureId::default()
                || !clip.contains(point)
                || !mesh.calc_bounds().contains(point)
            {
                return None;
            }
            mesh.indices.chunks_exact(3).find_map(|indices| {
                let [a, b, c] = std::array::from_fn(|i| mesh.vertices[indices[i] as usize]);
                let area = cross(b.pos - a.pos, c.pos - a.pos);
                if area.abs() < f32::EPSILON {
                    return None;
                }
                let v = cross(point - a.pos, c.pos - a.pos) / area;
                let w = cross(b.pos - a.pos, point - a.pos) / area;
                let u = 1.0 - v - w;
                (u.min(v).min(w) >= -1e-4).then(|| {
                    u * a.color.a() as f32 + v * b.color.a() as f32 + w * c.color.a() as f32
                })
            })
        })
        .fold(0.0, f32::max)
}

fn check_panel_surfaces(host: &mut Host) {
    use Kind::{Chat, Hud, Inventory, Quickbars};
    host.width = 1600.0;
    host.port.chat.visible = true;
    for id in ["hud-quest-tracker", "hud-quest-1"] {
        host.port.hud.set_class(id, "hud-hidden", false);
    }
    host.port
        .hud
        .set_text("hud-quest-1-title", "Beneath the Forgotten Temple");
    for dpi in [1.0, 2.0] {
        host.dpi = dpi;
        let output = host.frame([]);
        for (kind, id, offset, min_alpha) in [
            (Inventory, "inventory-window", egui::vec2(16.0, 22.0), 225.0),
            (Chat, "chat-window", egui::vec2(16.0, 22.0), 190.0),
            (Quickbars, "quickbar", egui::vec2(24.0, 24.0), 190.0),
            (Hud, "hud-quest-1", egui::vec2(12.0, 14.0), 175.0),
        ] {
            let alpha = surface_alpha_at(&output, host.rect(kind, id).min + offset);
            assert!(
                alpha >= min_alpha,
                "{id} at {dpi}×: expected visible background, sampled alpha {alpha}"
            );
        }
    }
    host.port
        .hud
        .set_class("hud-quest-tracker", "hud-hidden", true);
    host.port.chat.visible = false;
    host.width = WIDTH;
    host.frame([]);
}

fn publish_values(port: &mut RmlUiPort) {
    let hud = &mut port.hud;
    hud.set_text("hud-player-name", r#"Aria <b id="spoof">R</b>&lt; {{lv}}"#);
    hud.set_text("hud-player-level", "Lv. 42");
    hud.set_meter("hud-player-hp", 75, 200);
    hud.set_meter("hud-player-mp", 19, 80);
    hud.set_meter("hud-player-xp", 225, 900);
    hud.set_text("hud-target-name", "Glass <Slime> & Co.");
    hud.set_text("hud-target-level", "Lv. 12");
    hud.set_meter("hud-target-hp", 45, 90);
    hud.set_text("hud-summon-label", "Summoning Gauge: 7 / 12");
    hud.set_meter("hud-summon", 7, 12);
    hud.set_slot(
        "hud-player-ammo-icon",
        SlotVisual {
            sprite: Some(sprite(AMMO)),
            quantity: Some(17),
            ..Default::default()
        },
    );
    hud.set_buffs(vec![BuffVisual {
        sprite: Some(sprite(BUFF)),
        initial: 'H',
        expiring: false,
    }]);
    for (kind, id, cell) in [
        (Kind::Inventory, SLOT, BAG),
        (Kind::Quickbars, "quick-slot-0", QUICK),
        (Kind::Quickbars, "quick-slot-12", QUICK2),
    ] {
        kind.panel(port).set_slot(
            id,
            SlotVisual {
                sprite: Some(sprite(cell)),
                ..Default::default()
            },
        );
    }
    port.quickbars.set_text("quick-slot-12-level", "Lv. 3");
    port.quickbars.set_slot(
        "quick-slot-14",
        SlotVisual {
            sprite: Some(sprite([208.0, 16.0])),
            quantity: Some(392),
            ..Default::default()
        },
    );
}

#[test]
fn modern_player_hud_renders_the_flourish_without_grabbing_the_pointer() {
    let _guard = HOST_LOCK.lock().unwrap_or_else(|err| err.into_inner());
    let mut host = Host::new(&[Kind::Hud]);
    let id = "hud-player-flourish";
    for dpi in [1.0, 2.0] {
        host.dpi = dpi;
        let output = host.frame([]);
        let flourish = host.rect(Kind::Hud, id);
        let hp = host.rect(Kind::Hud, "hud-player-hp");
        let ammo = host.rect(Kind::Hud, "hud-player-ammo");
        near(ammo.left() - hp.right(), 26.0, "ammo gap");
        assert!(flourish.intersects(hp) && flourish.right() < ammo.left());
        let texture = host.runtime.atlases.by_name[HUD_FLOURISH];
        assert!(output.shapes.iter().any(|shape| matches!(
            &shape.1,
            egui::Shape::Mesh(mesh) if mesh.texture_id == texture && mesh.calc_bounds() == flourish
        )));

        let outside_player = egui::pos2(flourish.right() - 3.0, flourish.center().y);
        host.frame([egui::Event::PointerMoved(outside_player)]);
        assert!(!host.port.pointer_over_ui());
    }

    host.port.theme = UiTheme::Classic;
    host.frame([]);
    assert!(host.port.hud.rect(id).is_none());
}

#[test]
fn compact_buffs_wrap_without_covering_the_tracker_or_world() {
    let _guard = HOST_LOCK.lock().unwrap_or_else(|err| err.into_inner());
    for (theme, width, height, dpi, icons_per_row) in [
        (UiTheme::Modern, WIDTH, REGULAR, 1.0, 10),
        (UiTheme::Modern, 460.0, SHORT, 1.25, 6),
        (UiTheme::Classic, WIDTH, REGULAR, 2.0, 11),
        (UiTheme::Classic, 460.0, SHORT, 1.0, 7),
    ] {
        let mut host = Host::new(&[Kind::Hud]);
        host.port.theme = theme;
        host.width = width;
        host.height = height;
        host.dpi = dpi;
        host.port
            .hud
            .set_class("hud-quest-tracker", "hud-hidden", false);
        let tracker = |host: &Host| host.rect(Kind::Hud, "hud-quest-tracker").top();
        let buff_box = |host: &mut Host, id: &str| {
            let doc = host.runtime.visible_document(Kind::Hud).unwrap();
            let view = View::from_egui(&host.ctx).unwrap();
            host.runtime.logical_box(view, doc, id).unwrap().unwrap()
        };
        let first = "hud-player-buff-0";
        host.port.hud.set_buffs(Vec::new());
        host.frame([]);
        let base_tracker = tracker(&host);
        assert!(host.markup(Kind::Hud, "hud-player-buffs").is_empty());

        let buffs = |len| {
            (0..len)
                .map(|index| BuffVisual {
                    sprite: (index == 0).then(|| sprite(BUFF)),
                    initial: 'B',
                    expiring: index == 0,
                })
                .collect()
        };
        host.port.hud.set_buffs(buffs(icons_per_row));
        let output = host.frame([]);
        let (quad, _) = atlas_quad(&output, BUFF);
        near(quad.width(), 16.0, "buff width");
        near(quad.height(), 16.0, "buff height");
        near(tracker(&host), base_tracker, "tracker with one buff row");

        host.port.hud.set_buffs(buffs(icons_per_row + 1));
        host.frame([]);
        let first_rect = buff_box(&mut host, first);
        let last_id = format!("hud-player-buff-{icons_per_row}");
        let last_rect = buff_box(&mut host, &last_id);
        near(
            last_rect.left(),
            first_rect.left(),
            "start of the second row",
        );
        near(last_rect.top() - first_rect.top(), 18.0, "buff row pitch");
        let tracker_shift = if theme == UiTheme::Modern { 18.0 } else { 0.0 };
        near(
            tracker(&host),
            base_tracker + tracker_shift,
            "tracker with two buff rows",
        );

        host.frame([egui::Event::PointerMoved(first_rect.center())]);
        host.expect_hover(Some((Kind::Hud, first)));
        let outside_ui = host.screen().left_bottom() + egui::vec2(12.0, -30.0);
        host.frame([egui::Event::PointerMoved(outside_ui)]);
        assert!(!host.port.pointer_over_ui());
        host.port.hud.visible = false;
        host.frame([]);
        assert!(host.runtime.visible_document(Kind::Hud).is_none());
    }
}

fn check_values(host: &mut Host) {
    for (id, expected) in [
        (
            "hud-player-name",
            "Aria &lt;b id=&quot;spoof&quot;&gt;R&lt;/b&gt;&amp;lt; {{lv}}",
        ),
        ("hud-player-level", "Lv. 42"),
        ("hud-player-hp-value", "75 / 200"),
        ("hud-player-hp-percent", "37%"),
        ("hud-player-mp-value", "19 / 80"),
        ("hud-player-mp-percent", "23%"),
        ("hud-target-name", "Glass &lt;Slime&gt; &amp; Co."),
        ("hud-target-level", "Lv. 12"),
        ("hud-target-hp-value", "45 / 90"),
        ("hud-target-hp-percent", "50%"),
        ("hud-summon-label", "Summoning Gauge: 7 / 12"),
        ("hud-summon-value", "7 / 12"),
        ("hud-summon-percent", "58%"),
    ] {
        assert_eq!(host.markup(Kind::Hud, id), expected, "{id}");
    }
    assert_eq!(host.markup(Kind::Quickbars, "quick-slot-12-key"), "F1");
    assert_eq!(host.markup(Kind::Quickbars, "quick-slot-12-level"), "Lv. 3");
    for (track, fill, fraction, border) in [
        ("hud-player-hp", "hud-player-hp-fill", 0.375, 2.0),
        ("hud-player-mp", "hud-player-mp-fill", 0.2375, 2.0),
        ("hud-player-xp", "hud-player-xp-fill", 0.25, 0.0),
        ("hud-target-hp", "hud-target-hp-fill", 0.5, 2.0),
        ("hud-summon-gauge", "hud-summon-fill", 7.0 / 12.0, 2.0),
    ] {
        let interior = host.rect(Kind::Hud, track).width() - border;
        near(
            host.rect(Kind::Hud, fill).width(),
            interior * fraction,
            fill,
        );
    }
}

fn check_layout(host: &Host, output: &egui::FullOutput) {
    use Kind::{Hud, Inventory, Quickbars};

    let screen = host.screen();
    assert_eq!(host.runtime.context.dp_ratio(), host.dpi);
    assert_eq!(
        host.runtime.context.dimensions(),
        [(WIDTH * host.dpi) as u32, (host.height * host.dpi) as u32]
    );
    let short = host.height == SHORT;
    let (bar_width, slot_size, icon_size) = if short {
        (393.0, 28.0, 26.0)
    } else {
        (561.0, 40.0, 40.0)
    };
    for (bar, bottom) in [
        ("quickbar", 10.0),
        ("quickbar2", if short { 69.0 } else { 78.0 }),
    ] {
        let rect = host.rect(Quickbars, bar);
        near(rect.width(), bar_width, bar);
        near(rect.center().x, screen.center().x, bar);
        near(screen.bottom() - rect.bottom(), bottom, bar);
    }
    for id in ["quick-slot-0", "quick-slot-12"] {
        let rect = host.rect(Quickbars, id);
        near(rect.width(), slot_size, id);
        near(rect.height(), slot_size, id);
    }
    let stack = host.rect(Quickbars, "quick-slot-14");
    let (mut top, mut bottom) = (stack, stack);
    top.max.y = stack.center().y;
    bottom.min.y = stack.center().y;
    assert!(
        has_glyphs(host, output, top),
        "stack count belongs above the key hint"
    );
    assert!(
        has_glyphs(host, output, bottom),
        "stack key hint must remain visible"
    );
    let inventory = host.rect(Inventory, "inventory-window");
    near(inventory.left() - screen.left(), 200.0, "inventory left");
    near(
        inventory.top() - screen.top(),
        if short { 6.0 } else { 200.0 },
        "inventory top",
    );
    near(host.rect(Inventory, TITLE).height(), 48.0, TITLE);
    near(
        host.rect(Hud, "hud-player").top() - screen.top(),
        12.0,
        "player top",
    );
    near(
        host.rect(Hud, "hud-target").center().x,
        screen.center().x,
        "target center",
    );
    near(
        screen.bottom() - host.rect(Hud, "hud-summon").bottom(),
        18.0,
        "summon bottom",
    );

    for (kind, id, cell, w, h) in [
        (Hud, "hud-player-ammo-icon", AMMO, 40.0, 40.0),
        (Hud, "hud-player-buffs", BUFF, 16.0, 16.0),
        (Inventory, SLOT, BAG, 40.0, 40.0),
        (Quickbars, "quick-slot-0", QUICK, icon_size, icon_size),
        (Quickbars, "quick-slot-12", QUICK2, icon_size, icon_size),
    ] {
        let (quad, clip) = atlas_quad(output, cell);
        near(quad.width(), w, id);
        near(quad.height(), h, id);
        assert!(
            host.rect(kind, id).contains(quad.center()),
            "{id}: {quad:?} is misplaced"
        );
        assert!(
            clip.contains(quad.center()) && screen.contains_rect(clip),
            "{id}: unexpected clip {clip:?}"
        );
    }
}

fn check_pointer_and_tabs(host: &mut Host) {
    use Kind::{Hud, Inventory, Quickbars};

    host.click(Hud, "hud-player-name");
    host.expect_click(Some((Hud, "hud-player-name")));
    for id in ["hud-target-hp", "hud-summon-gauge"] {
        host.frame([egui::Event::PointerMoved(host.rect(Hud, id).center())]);
        assert!(!host.port.pointer_over_ui(), "{id} must be passive");
        host.expect_hover(None);
    }
    // Raw hover distinguishes the hit-only egui drag handles from their slot targets.
    for (kind, id) in [
        (Inventory, TITLE),
        (Inventory, SLOT),
        (Quickbars, "quickbar-drag"),
        (Quickbars, "quick-slot-0"),
    ] {
        host.click(kind, id);
        host.expect_click(None);
    }

    let lock = host.rect(Quickbars, LOCK).center();
    host.frame([button(lock, true)]);
    host.frame([egui::Event::PointerGone]);
    host.expect_click(None);
    host.frame([]);
    assert!(!host.port.pointer_over_ui());
    host.expect_hover(None);
    host.frame([button(lock, false)]);
    host.expect_click(None);
    host.click(Quickbars, LOCK);
    host.expect_click(Some((Quickbars, LOCK)));
    host.frame([]);
    host.expect_click(None);

    let close = host.rect(Inventory, CLOSE).center();
    host.frame([button(close, true)]);
    host.windows.settings_open = true;
    host.frame([]);
    assert!(host.port.native_pointer_blocked());
    assert!(
        host.port.pointer_over_ui(),
        "modal should not expose the world behind the overlay"
    );
    host.expect_hover(None);
    host.windows.settings_open = false;
    host.frame([button(close, false)]);
    host.expect_click(None);

    host.native_cover = Some(egui::Rect::from_center_size(close, egui::vec2(60.0, 48.0)));
    host.frame([]); // Prime egui's area hit-test for the next input prepass.
    host.frame([button(close, true), button(close, false)]);
    assert!(
        !host.port.native_pointer_blocked(),
        "an ordinary native area is not a modal"
    );
    assert!(host.port.pointer_over_ui());
    host.expect_hover(None);
    host.expect_click(None);
    host.native_cover = None;
    host.frame([]);
    host.click(Inventory, CLOSE);
    host.expect_click(Some((Inventory, CLOSE)));

    let from = host.rect(Quickbars, "quick-slot-0").center();
    let to = host.rect(Inventory, SLOT).center();
    let world = host.screen().right_center() - egui::vec2(10.0, 0.0);
    host.frame([button(from, true)]);
    host.dnd.dragged_item = Some(DragAndDropId::Hotbar(0, 0));
    host.frame([egui::Event::PointerMoved(to)]);
    host.expect_hover(Some((Inventory, SLOT)));
    // The slot owns the release even if egui's latest pointer has already moved into the world.
    host.frame([button(to, false), egui::Event::PointerMoved(world)]);
    host.expect_hover(None);
    assert!(
        host.port.pointer_over_ui(),
        "lost raw ownership of the slot release"
    );
    host.expect_click(None);
    host.dnd.dragged_item = None;

    for (tab, hidden, shown) in [
        ("inventory-avatar-tab-consume", SLOT, "inventory-slot-31"),
        (
            "inventory-tab-costume",
            "inventory-slot-31",
            "costume-inventory-slot-1",
        ),
        (
            "inventory-tab-pat",
            "costume-inventory-slot-1",
            "inventory-slot-91",
        ),
        (
            "inventory-tab-avatar",
            "inventory-slot-91",
            "inventory-slot-31",
        ),
        ("inventory-avatar-tab-equipment", "inventory-slot-31", SLOT),
    ] {
        host.click(Inventory, tab);
        host.expect_click(None);
        assert!(
            host.port.inventory.rect(hidden).is_none(),
            "{tab} left {hidden} visible"
        );
        host.rect(Inventory, shown);
    }
}

fn check_menu(host: &mut Host) {
    let launcher = host.rect(Kind::Menu, "hud-menu-toggle");
    near(
        launcher.right(),
        host.screen().right() - 12.0,
        "launcher right",
    );
    let menu_texture = host.runtime.atlases.by_name[MENU_ATLAS];
    let frame = host.frame([]);
    assert!(frame.shapes.iter().any(
        |shape| matches!(&shape.1, egui::Shape::Mesh(mesh) if mesh.texture_id == menu_texture)
    ));
    assert!(host.port.menu.rect("hud-menu-inventory").is_none());
    host.click(Kind::Menu, "hud-menu-toggle");
    host.expect_click(Some((Kind::Menu, "hud-menu-toggle")));

    host.windows.menu_open = true;
    host.frame([]);
    assert!(host.port.hud.rect("hud-player").is_none());
    assert!(host.port.quickbars.rect("quickbar").is_none());
    assert!(host.port.menu.rect("hud-menu-admin-panel").is_none());
    host.frame([egui::Event::PointerMoved(host.screen().center())]);
    assert!(
        !host.port.pointer_over_ui(),
        "the menu center is click-through"
    );
    host.click(Kind::Menu, "hud-menu-inventory");
    host.expect_click(Some((Kind::Menu, "hud-menu-inventory")));
    host.port
        .menu
        .set_class("rose-hud-menu", "hud-menu-has-staff", true);
    host.port
        .menu
        .set_text("hud-menu-staff-label", "Support Panel");
    let output = host.frame([]);
    let label = host.rect(Kind::Menu, "hud-menu-staff-label");
    assert!(has_glyphs(host, &output, label));
    host.click(Kind::Menu, "hud-menu-admin-panel");
    host.expect_click(Some((Kind::Menu, "hud-menu-admin-panel")));
    host.port
        .menu
        .set_class("rose-hud-menu", "hud-menu-has-staff", false);
    host.windows.menu_open = false;
    host.frame([]);
    assert!(host.port.hud.rect("hud-player").is_some());
    assert!(host.port.quickbars.rect("quickbar").is_some());
}

fn check_minimap(host: &mut Host) {
    use Kind::Minimap;
    const MAP: egui::TextureId = egui::TextureId::User(57);
    host.port.minimap.visible = true;
    host.port
        .minimap
        .set_text("minimap-zone-name", "Training Ground & Field");
    host.frame([]);
    let viewport = host.rect(Minimap, "minimap-viewport");
    near(viewport.width(), 152.0, "minimap width");
    near(viewport.top(), host.screen().top() + 18.0, "minimap top");
    near(
        viewport.right(),
        host.screen().right() - 68.0,
        "minimap right",
    );
    host.port.minimap.map_image = Some(super::super::MapImage {
        texture: MAP,
        dimensions: [300, 240],
        rect: egui::Rect::from_min_size(egui::pos2(-90.0, -36.0), egui::vec2(300.0, 240.0)),
        circular: true,
    });
    host.port.minimap.set_markup("minimap-markers", "<div id=\"minimap-npc-3\" class=\"minimap-marker minimap-npc\" style=\"left:78dp;top:61dp\" />");
    let output = host.frame([]);
    let map = output
        .shapes
        .iter()
        .find_map(|s| match &s.1 {
            egui::Shape::Mesh(mesh) if mesh.texture_id == MAP => Some(mesh),
            _ => None,
        })
        .expect("minimap texture must render");
    assert_eq!(map.vertices.len(), 64);
    for vertex in &map.vertices {
        near(
            vertex.pos.distance(viewport.center()),
            76.0,
            "circular image geometry",
        );
        let local = vertex.pos - viewport.min;
        near(vertex.uv.x * 300.0, local.x + 90.0, "map texture x");
        near(vertex.uv.y * 240.0, local.y + 36.0, "map texture y");
    }
    host.frame([egui::Event::PointerMoved(
        viewport.min + egui::vec2(2.0, 2.0),
    )]);
    assert!(
        !host.port.pointer_over_ui(),
        "docked map corners are click-through"
    );
    host.frame([egui::Event::PointerMoved(
        viewport.min + egui::vec2(78.0, 61.0),
    )]);
    host.expect_hover(Some((Minimap, "minimap-npc-3")));

    host.click(Minimap, "minimap-expand");
    host.expect_click(Some((Minimap, "minimap-expand")));
    host.port
        .minimap
        .set_class("rose-minimap", "minimap-expanded", true);
    if let Some(map) = &mut host.port.minimap.map_image {
        map.circular = false;
    }
    let output = host.frame([]);
    for id in ["minimap-zoom-in", "minimap-zoom-out", "minimap-close"] {
        assert!(
            has_glyphs(host, &output, host.rect(Minimap, id)),
            "{id} has no visible text"
        );
    }
    near(
        host.rect(Minimap, "minimap-viewport").width(),
        host.screen().width(),
        "expanded map width",
    );
    host.click(Minimap, "minimap-close");
    host.expect_click(Some((Minimap, "minimap-close")));
    host.port.minimap.visible = false;
    host.port.minimap.map_image = None;
    host.frame([]);
}

fn check_chat(host: &mut Host) {
    host.width = 1600.0;
    host.port.chat.visible = true;
    let mut markup = String::new();
    for _ in 0..20 {
        markup.push_str("<div>Earlier line</div>");
    }
    markup.push_str("<div id=\"chat-test-last\">");
    super::super::push_escaped_text(&mut markup, "New <line> & {{literal}}");
    markup.push_str("</div>");
    host.port.chat.set_markup_follow_end("chat-game", markup);
    host.port
        .chat
        .set_markup_follow_end("chat-system", "<div>System line</div>");
    let output = host.frame([]);
    for id in [
        "chat-tab-all",
        "chat-tab-discord",
        "chat-send",
        "chat-close",
    ] {
        assert!(
            has_glyphs(host, &output, host.rect(Kind::Chat, id)),
            "{id} has no visible text"
        );
    }
    let chat = host.rect(Kind::Chat, "chat-window");
    near(chat.width(), 450.0, "chat width");
    near(chat.height(), 300.0, "chat height");
    near(chat.bottom(), host.screen().bottom() - 10.0, "chat bottom");
    let game = host.rect(Kind::Chat, "chat-game");
    assert!(game.height() > host.rect(Kind::Chat, "chat-system").height());
    assert!(host
        .markup(Kind::Chat, "chat-game")
        .contains("&lt;line&gt; &amp; {{literal}}"));
    let doc = host
        .runtime
        .documents
        .iter()
        .find(|doc| doc.kind == Kind::Chat)
        .unwrap()
        .id;
    let last = host
        .runtime
        .context
        .element_box(doc, "chat-test-last")
        .unwrap()
        .unwrap();
    let view = host.runtime.last_view.unwrap();
    assert!(
        game.contains(view.point(last.min)),
        "chat should follow the last line after layout"
    );
    host.click(Kind::Chat, "chat-send");
    host.expect_click(Some((Kind::Chat, "chat-send")));
    host.click(Kind::Chat, "chat-tab-clan");
    host.expect_click(Some((Kind::Chat, "chat-tab-clan")));
    let trade = host.rect(Kind::Chat, "chat-tab-trade").center();
    host.frame([button(trade, true), button(trade, false)]);
    host.expect_click(None);
    assert!(host.port.pointer_over_ui());
    host.windows.menu_open = true;
    host.frame([]);
    assert!(host.port.chat.rect("chat-window").is_none());
    host.windows.menu_open = false;
    host.height = SHORT;
    host.frame([]);
    near(
        host.rect(Kind::Chat, "chat-window").height(),
        170.0,
        "short chat height",
    );
    check_chat_docking(host);
    host.height = REGULAR;
    host.width = WIDTH;
    host.port.chat.visible = false;
    host.frame([]);
}

fn check_chat_docking(host: &mut Host) {
    host.port.inventory.visible = false;
    host.port
        .hud
        .set_class("hud-quest-tracker", "hud-hidden", false);
    for (row, title) in [
        "Lillith, Woman of the Cosmos (Second Job Change)",
        "Secretly Learning to Drive",
        "Beneath the Forgotten Temple",
    ]
    .into_iter()
    .enumerate()
    {
        let id = format!("hud-quest-{}", row + 1);
        host.port.hud.set_class(&id, "hud-hidden", false);
        host.port.hud.set_text(format!("{id}-title"), title);
    }
    host.port.hud.set_markup(
        "hud-quest-3-objectives",
        "<div class=\"hud-quest-objective\">Sealed Shamanic Relic 12/18</div>",
    );
    for (width, height) in [(1024.0, 600.0), (1280.0, 720.0), (800.0, 400.0)] {
        host.width = width;
        host.height = height;
        for dpi in [1.0, 2.0] {
            host.dpi = dpi;
            let output = host.frame([]);
            let chat = host.rect(Kind::Chat, "chat-window");
            assert!(host.screen().contains_rect(chat));
            for id in ["quickbar", "quickbar2"] {
                let bar = host.rect(Kind::Quickbars, id);
                assert!(
                    !chat.intersects(bar),
                    "chat {chat:?} overlaps {id} {bar:?} at {width}×{height} ({dpi}×)"
                );
            }
            let tracker = host.rect(Kind::Hud, "hud-quest-tracker");
            assert!(
                !chat.intersects(tracker),
                "chat obscures the quest tracker: {chat:?} {tracker:?} at {width}×{height}"
            );
            assert!(chat.contains_rect(host.rect(Kind::Chat, "chat-input")));
            let send = host.rect(Kind::Chat, "chat-send");
            assert!(chat.contains_rect(send) && has_glyphs(host, &output, send));
            host.click(Kind::Chat, "chat-send");
            host.expect_click(Some((Kind::Chat, "chat-send")));
        }
    }
    host.port
        .hud
        .set_class("hud-quest-tracker", "hud-hidden", true);
    host.port.inventory.visible = true;
}

fn check_short_scroll(host: &mut Host) {
    use Kind::Inventory;
    const SCROLL: &str = "inventory-scroll";

    host.height = SHORT;
    host.frame([]);
    // Choose a cutoff inside the first slot using the laid-out boxes, not font metrics.
    let scroll = host.rect(Inventory, SCROLL);
    let slot = host.rect(Inventory, SLOT);
    assert!(scroll.bottom() > slot.center().y);
    host.height -= (scroll.bottom() - slot.center().y).round();
    let output = host.frame([]);
    let (quad, clip) = atlas_quad(&output, BAG);
    near(
        clip.bottom(),
        host.rect(Inventory, SCROLL).bottom(),
        "inventory scissor",
    );
    assert!(
        quad.top() < clip.bottom() && clip.bottom() < quad.bottom(),
        "expected a partially clipped icon: {quad:?}, {clip:?}"
    );

    let x = quad.center().x;
    let clipped = egui::pos2(x, clip.bottom() + 2.0);
    assert!(host.screen().contains(clipped) && quad.contains(clipped));
    host.frame([egui::Event::PointerMoved(clipped)]);
    assert_ne!(
        host.port.inventory.hovered(),
        Some(SLOT),
        "clipped part of the slot owns input"
    );

    let visible = egui::pos2(x, (quad.top() + clip.bottom()) * 0.5);
    let title = host.rect(Inventory, TITLE);
    let close = host.rect(Inventory, CLOSE);
    let expected_top = host.rect(Inventory, SLOT).top() - 40.0;
    host.frame([
        egui::Event::PointerMoved(visible),
        egui::Event::Scroll(egui::vec2(0.0, -40.0)),
    ]);
    host.expect_hover(Some((Inventory, SLOT)));
    host.expect_click(None);
    // RmlUi smooth scroll is driven by its wall clock, not egui's input time.
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let top = host.rect(Inventory, SLOT).top();
        if (top - expected_top).abs() <= 1.0 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "wheel moved {SLOT} to {top}, expected {expected_top}"
        );
        std::thread::sleep(Duration::from_millis(5));
        host.frame([]);
    }
    // A scroll with the wrong scale can briefly pass through the expected offset.
    std::thread::sleep(Duration::from_millis(32));
    host.frame([]);
    near(
        host.rect(Inventory, SLOT).top(),
        expected_top,
        "settled wheel offset",
    );
    assert_eq!(host.rect(Inventory, TITLE), title);
    assert_eq!(host.rect(Inventory, CLOSE), close);
    host.expect_click(None);
}

fn check_entry() {
    let mut host = Host::new(LOGIN_DOCUMENTS);
    host.port.server_select.visible = false;
    host.port
        .login
        .set_class("login-account-link", "login-hidden", false);
    for dpi in [1.0, 2.0] {
        host.dpi = dpi;
        host.frame([]);
        let login = host.rect(Kind::Login, "login-window");
        near(login.center().x, host.screen().center().x, "centered login");
        near(login.center().y, host.screen().center().y, "centered login");
        near(login.width(), 280.0, "login card width");
        assert!(host.port.login.boxes.keys().all(|id| !id.contains("guest")));
        assert!(host.markup(Kind::Login, "login-password").is_empty());
        host.click(Kind::Login, "login-submit");
        host.expect_click(Some((Kind::Login, "login-submit")));
    }
    host.port.login.visible = false;
    host.port.server_select.visible = true;
    host.port.server_select.set_markup(
        "server-select-worlds",
        "<div class=\"server-select-row\" id=\"server-select-world-3\">Test World</div>",
    );
    host.frame([]);
    assert!(host.port.login.rect("login-window").is_none());
    host.click(Kind::ServerSelect, "server-select-back");
    host.expect_click(Some((Kind::ServerSelect, "server-select-back")));
    drop(host);

    let mut host = Host::new(CHARACTER_DOCUMENTS);
    host.dpi = 2.0;
    host.port
        .characters
        .set_class("characters-select", "characters-hidden", false);
    host.port
        .characters
        .set_class("characters-select-play", "characters-disabled", false);
    host.port.characters.set_markup(
        "characters-list",
        "<div class=\"characters-row\" id=\"characters-row-1-0\">Test Character</div>",
    );
    host.frame([]);
    near(
        host.rect(Kind::Characters, "characters-select").right(),
        host.screen().right() - WIDTH * 0.1,
        "character select right",
    );
    host.click(Kind::Characters, "characters-select-play");
    host.expect_click(Some((Kind::Characters, "characters-select-play")));
    host.port
        .characters
        .set_class("characters-select", "characters-hidden", true);
    host.port
        .characters
        .set_class("characters-create", "characters-hidden", false);
    host.height = SHORT;
    host.frame([]);
    assert!(host.port.characters.rect("characters-select").is_none());
    assert!(host
        .screen()
        .contains_rect(host.rect(Kind::Characters, "characters-create-name")));
    host.click(Kind::Characters, "characters-create-face-next");
    host.expect_click(Some((Kind::Characters, "characters-create-face-next")));
}

fn check_state_lifecycle() {
    use bevy::{app::StateTransition, prelude::NextState};

    let mut app = App::new();
    app.add_state::<AppState>();
    #[cfg(feature = "packed-assets")]
    app.insert_resource(EmbeddedTestAssets);
    install(&mut app);
    app.world.run_schedule(StateTransition);
    assert!(app.world.resource::<RmlUiPort>().login.ready);
    for (state, ready) in [
        (AppState::GameCharacterSelect, CHARACTER_DOCUMENTS),
        (AppState::Game, GAME_DOCUMENTS),
        (AppState::GameLogin, LOGIN_DOCUMENTS),
    ] {
        app.world.resource_mut::<NextState<AppState>>().set(state);
        app.world.run_schedule(StateTransition);
        let runtime = app.world.non_send_resource::<Runtime>();
        assert!(runtime
            .documents
            .iter()
            .map(|doc| doc.kind)
            .eq(ready.iter().copied()));
    }
    app.world
        .resource_mut::<NextState<AppState>>()
        .set(AppState::ZoneViewer);
    app.world.run_schedule(StateTransition);
    assert!(!app.world.contains_resource::<RmlUiPort>());
    assert!(!app.world.contains_non_send::<Runtime>());
}

// The native bridge allows one active context per process.
#[test]
fn offline_host_smoke() {
    let _guard = HOST_LOCK.lock().unwrap_or_else(|err| err.into_inner());
    let mut host = Host::new(GAME_DOCUMENTS);
    publish_values(&mut host.port);
    host.frame([]);
    for id in ["hud-target", "hud-summon"] {
        assert!(host.port.hud.rect(id).is_none(), "{id} must start hidden");
        host.port.hud.set_class(id, "hud-hidden", false);
    }

    for height in [SHORT, REGULAR] {
        host.height = height;
        for dpi in [1.0, 2.0] {
            host.dpi = dpi;
            let output = host.frame([]);
            check_layout(&host, &output);
        }
    }
    check_values(&mut host);
    check_panel_surfaces(&mut host);
    check_pointer_and_tabs(&mut host);
    check_menu(&mut host);
    check_chat(&mut host);
    check_minimap(&mut host);
    check_short_scroll(&mut host);
    progression::check_panels(&mut host);

    for id in ["hud-target", "hud-summon"] {
        host.port.hud.set_class(id, "hud-hidden", true);
    }
    host.frame([]);
    for id in [
        "hud-target",
        "hud-target-hp",
        "hud-summon",
        "hud-summon-gauge",
    ] {
        assert!(host.port.hud.rect(id).is_none(), "{id} left a visible box");
    }
    drop(host);
    check_entry();
    check_state_lifecycle();
}
