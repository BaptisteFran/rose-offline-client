//! Presentation state shared by the RmlUi front end and the existing game UI systems.

use std::collections::{BTreeMap, HashMap};

use bevy::prelude::Resource;
use bevy_egui::egui;

use crate::resources::UiSprite;
#[cfg(feature = "rmlui")]
use crate::resources::UiTheme;

#[cfg(feature = "rmlui")]
mod runtime;
#[cfg(all(feature = "rmlui", feature = "packed-assets"))]
pub(crate) use runtime::check_pack_assets;
#[cfg(feature = "rmlui")]
pub(crate) use runtime::install;

#[derive(Default, Resource)]
pub struct RmlUiPort {
    pub(crate) hud: Panel,
    pub(crate) inventory: Panel,
    pub(crate) quickbars: Panel,
    pub(crate) menu: Panel,
    pub(crate) chat: Panel,
    pub(crate) chat_editor_covers: Vec<egui::Rect>,
    pub(crate) minimap: Panel,
    #[cfg(feature = "rmlui")]
    pub(crate) login: Panel,
    #[cfg(feature = "rmlui")]
    pub(crate) server_select: Panel,
    pub(crate) characters: Panel,
    #[cfg(feature = "rmlui")]
    pub(crate) character_info: Panel,
    #[cfg(feature = "rmlui")]
    pub(crate) achievement_titles: Panel,
    #[cfg(feature = "rmlui")]
    pub(crate) skills: Panel,
    #[cfg(feature = "rmlui")]
    pub(crate) skill_tree: Panel,
    #[cfg(feature = "rmlui")]
    pub(crate) quest_list: Panel,
    #[cfg(feature = "rmlui")]
    pub(crate) pets: Panel,
    #[cfg(feature = "rmlui")]
    pub(crate) event_calendar: Panel,
    #[cfg(feature = "rmlui")]
    pub(crate) roulette: Panel,
    #[cfg(feature = "rmlui")]
    pub(crate) dungeon_finder: Panel,
    #[cfg(feature = "rmlui")]
    pub(crate) dungeon_leaderboard: Panel,
    #[cfg(feature = "rmlui")]
    pub(crate) character_preview: Panel,
    #[cfg(feature = "rmlui")]
    pub(crate) clan: Panel,
    #[cfg(feature = "rmlui")]
    pub(crate) friends: Panel,
    #[cfg(feature = "rmlui")]
    pub(crate) item_mall: Panel,
    #[cfg(feature = "rmlui")]
    pub(crate) personal_store: Panel,
    #[cfg(feature = "rmlui")]
    pub(crate) personal_store_setup: Panel,
    #[cfg(feature = "rmlui")]
    pub(crate) craft: Panel,
    #[cfg(feature = "rmlui")]
    pub(crate) craft_shop_setup: Panel,
    #[cfg(feature = "rmlui")]
    pub(crate) inscribe_scroll: Panel,
    #[cfg(feature = "rmlui")]
    pub(crate) disassemble: Panel,
    #[cfg(feature = "rmlui")]
    pub(crate) npc_store: Panel,
    #[cfg(feature = "rmlui")]
    pub(crate) bank: Panel,
    #[cfg(feature = "rmlui")]
    pub(crate) conversation: Panel,
    #[cfg(feature = "rmlui")]
    pub(crate) help: Panel,
    #[cfg(feature = "rmlui")]
    pub(crate) admin_panel: Panel,
    #[cfg(feature = "rmlui")]
    pub(crate) settings: Panel,
    #[cfg(feature = "rmlui")]
    pub(crate) system_menu: Panel,
    #[cfg(feature = "rmlui")]
    pub(crate) respawn: Panel,
    #[cfg(feature = "rmlui")]
    pub(crate) arua_guide: Panel,
    #[cfg(feature = "rmlui")]
    pub(crate) arua_catalog: Panel,
    #[cfg(feature = "rmlui")]
    pub(crate) message_box: Panel,
    #[cfg(feature = "rmlui")]
    pub(crate) message_box_id: Option<egui::Id>,
    #[cfg(feature = "rmlui")]
    theme: UiTheme,
    pointer_over_ui: bool,
    native_pointer_blocked: bool,
    scene_blocked_by_ui: bool,
}

impl RmlUiPort {
    pub(crate) fn pointer_over_ui(&self) -> bool {
        self.pointer_over_ui
    }

    pub(crate) fn native_pointer_blocked(&self) -> bool {
        self.native_pointer_blocked
    }

    pub(crate) fn scene_blocked_by_ui(&self) -> bool {
        self.scene_blocked_by_ui
    }
}

pub(crate) struct BuffVisual {
    pub(crate) sprite: Option<UiSprite>,
    pub(crate) initial: char,
    pub(crate) expiring: bool,
}

#[derive(Clone, Copy)]
pub(crate) struct MapImage {
    pub(crate) texture: egui::TextureId,
    pub(crate) dimensions: [u32; 2],
    /// Image bounds in logical points, relative to the map viewport.
    pub(crate) rect: egui::Rect,
    pub(crate) circular: bool,
}

#[cfg(feature = "rmlui")]
struct PanelImage {
    texture: egui::TextureId,
    size: [u32; 2],
}

#[derive(Default)]
pub(crate) struct SlotVisual {
    pub(crate) sprite: Option<UiSprite>,
    pub(crate) socket: Option<UiSprite>,
    pub(crate) broken: bool,
    pub(crate) quantity: Option<usize>,
    pub(crate) cooldown: Option<f32>,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum Field {
    Text,
    Markup,
    MarkupFollowEnd,
    Class(String),
    Property(String),
}

type Fields = BTreeMap<(String, Field), String>;

#[cfg(feature = "rmlui")]
#[derive(PartialEq, Eq)]
struct ControlState {
    value: String,
    disabled: bool,
}

#[derive(Default)]
pub(crate) struct Panel {
    pub(crate) ready: bool,
    pub(crate) visible: bool,
    #[cfg(feature = "rmlui")]
    pub(crate) raise_requested: bool,
    boxes: HashMap<String, egui::Rect>,
    clicks: Vec<String>,
    hovered: Option<String>,
    fields: Fields,
    slots: BTreeMap<String, SlotVisual>,
    #[cfg(feature = "rmlui")]
    structure: Option<(String, String)>,
    #[cfg(feature = "rmlui")]
    slot_boxes: Vec<String>,
    #[cfg(feature = "rmlui")]
    controls: BTreeMap<String, ControlState>,
    #[cfg(feature = "rmlui")]
    form_changes: BTreeMap<String, String>,
    buffs: Option<Vec<BuffVisual>>,
    pub(crate) map_image: Option<MapImage>,
    #[cfg(feature = "rmlui")]
    images: BTreeMap<String, Option<PanelImage>>,
}

impl Panel {
    pub(crate) fn rect(&self, id: &str) -> Option<egui::Rect> {
        self.boxes.get(id).copied()
    }

    pub(crate) fn hovered(&self) -> Option<&str> {
        self.hovered.as_deref()
    }

    #[cfg(feature = "rmlui")]
    pub(crate) fn scrolled_hit_rect(&self, id: &str, viewport: &str) -> Option<egui::Rect> {
        let rect = self.rect(id)?.intersect(self.rect(viewport)?);
        rect.is_positive().then_some(rect)
    }

    #[cfg(feature = "rmlui")]
    pub(crate) fn hovered_in_scroll(&self, ctx: &egui::Context, id: &str, viewport: &str) -> bool {
        self.hovered() == Some(id)
            && self
                .scrolled_hit_rect(id, viewport)
                .zip(ctx.pointer_latest_pos())
                .is_some_and(|(rect, pos)| rect.contains(pos))
    }

    pub(crate) fn take_clicks(&mut self) -> Vec<String> {
        std::mem::take(&mut self.clicks)
    }

    pub(crate) fn take_matching_clicks(
        &mut self,
        mut matches: impl FnMut(&str) -> bool,
    ) -> Vec<String> {
        let mut matched = Vec::new();
        self.clicks.retain(|id| {
            if matches(id) {
                matched.push(id.clone());
                false
            } else {
                true
            }
        });
        matched
    }

    pub(crate) fn set_text(&mut self, id: impl Into<String>, text: impl Into<String>) {
        let mut text = text.into();
        if text.contains('\0') {
            text = text.replace('\0', "�");
        }
        self.fields.insert((id.into(), Field::Text), text);
    }

    /// Only for markup produced by application code. Use set_text for plain strings.
    pub(crate) fn set_markup(&mut self, id: impl Into<String>, markup: impl Into<String>) {
        self.fields
            .insert((id.into(), Field::Markup), markup.into());
    }

    /// Mount trusted application markup before updating fields on its children.
    /// Register any dynamic IDs that egui needs even when they aren't hovered.
    #[cfg(feature = "rmlui")]
    pub(crate) fn set_structure(
        &mut self,
        container: &str,
        markup: String,
        slot_boxes: Vec<String>,
    ) {
        self.structure = Some((container.into(), markup));
        self.slot_boxes = slot_boxes;
    }

    #[cfg(feature = "rmlui")]
    pub(crate) fn set_form_control(&mut self, id: String, value: String, disabled: bool) {
        self.controls.insert(id, ControlState { value, disabled });
    }

    #[cfg(feature = "rmlui")]
    pub(crate) fn take_form_changes(&mut self) -> BTreeMap<String, String> {
        std::mem::take(&mut self.form_changes)
    }

    /// As `set_markup`, but move the changed history to the latest line after layout.
    pub(crate) fn set_markup_follow_end(
        &mut self,
        id: impl Into<String>,
        markup: impl Into<String>,
    ) {
        self.fields
            .insert((id.into(), Field::MarkupFollowEnd), markup.into());
    }

    pub(crate) fn set_class(&mut self, id: impl Into<String>, class: &str, enabled: bool) {
        self.fields.insert(
            (id.into(), Field::Class(class.into())),
            if enabled { "1" } else { "0" }.into(),
        );
    }

    pub(crate) fn set_property(
        &mut self,
        id: impl Into<String>,
        property: &str,
        value: impl Into<String>,
    ) {
        self.fields
            .insert((id.into(), Field::Property(property.into())), value.into());
    }

    /// Paint an existing Bevy texture in the element's decorator, not a second UI layer.
    #[cfg(feature = "rmlui")]
    pub(crate) fn set_image(&mut self, id: &str, texture: egui::TextureId, size: [u32; 2]) {
        self.images
            .insert(id.into(), Some(PanelImage { texture, size }));
    }

    #[cfg(feature = "rmlui")]
    pub(crate) fn clear_image(&mut self, id: &str) {
        self.images.insert(id.into(), None);
    }

    pub(crate) fn set_slot(&mut self, id: impl Into<String>, visual: SlotVisual) {
        self.slots.insert(id.into(), visual);
    }

    pub(crate) fn set_buffs(&mut self, buffs: Vec<BuffVisual>) {
        self.buffs = Some(buffs);
    }

    pub(crate) fn set_meter(&mut self, id: &str, current: i64, maximum: i64) {
        self.set_unsigned_meter(id, current.max(0) as u64, maximum.max(0) as u64);
    }

    pub(crate) fn set_unsigned_meter(&mut self, id: &str, current: u64, maximum: u64) {
        let percent = if maximum > 0 {
            100.0 * ((current as f64) / (maximum as f64)).clamp(0.0, 1.0)
        } else {
            0.0
        };
        self.set_property(format!("{id}-fill"), "width", format!("{percent:.3}%"));
        if id != "hud-player-xp" {
            self.set_text(format!("{id}-value"), format!("{current} / {maximum}"));
            self.set_text(format!("{id}-percent"), format!("{}%", percent as u32));
        }
    }
}

pub(crate) fn push_escaped_text(markup: &mut String, text: &str) {
    for ch in text.chars() {
        match ch {
            '&' => markup.push_str("&amp;"),
            '<' => markup.push_str("&lt;"),
            '>' => markup.push_str("&gt;"),
            '"' => markup.push_str("&quot;"),
            '\'' => markup.push_str("&#39;"),
            // RmlUi scans for data bindings before decoding text entities.
            '{' => markup.push_str("&#123;"),
            '}' => markup.push_str("&#125;"),
            '\0' => markup.push(char::REPLACEMENT_CHARACTER),
            _ => markup.push(ch),
        }
    }
}

/// Attach existing egui handlers to RmlUi's boxes without creating a competing
/// window or changing the stacking order. Callers must also check the RmlUi hit ID.
pub(crate) fn with_hit_ui<R>(
    ctx: &egui::Context,
    panel: &str,
    rect: egui::Rect,
    enabled: bool,
    draw: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    let mut ui = egui::Ui::new(
        ctx.clone(),
        egui::LayerId::background(),
        egui::Id::new(("rmlui_hit_regions", panel)),
        rect,
        rect.intersect(ctx.screen_rect()),
    );
    ui.set_enabled(enabled);
    draw(&mut ui)
}

/// RmlUi draws the input field; egui provides native editing, IME and masking.
/// The separate background layer paints above the document but below native dialogs.
pub(crate) fn edit_in_box(
    ctx: &egui::Context,
    id: egui::Id,
    rect: egui::Rect,
    enabled: bool,
    editor: egui::TextEdit<'_>,
) -> egui::Response {
    let font = egui::FontId::proportional(13.0);
    let row_height = ctx.fonts(|fonts| fonts.row_height(&font));
    let inset = ctx.style().interaction.resize_grab_radius_side + 1.0;
    let hit = rect.shrink(inset);
    let layer = egui::Area::new(id.with("rmlui-editor"))
        .order(egui::Order::Background)
        .fixed_pos(hit.min)
        .constrain(false)
        .interactable(enabled && hit.is_positive())
        .enabled(false)
        .show(ctx, |ui| ui.set_min_size(hit.size().max(egui::Vec2::ZERO)))
        .response
        .layer_id;
    let text = rect.shrink2(egui::vec2(
        6.0_f32.min(rect.width() * 0.25),
        ((rect.height() - row_height) * 0.5).max(0.0),
    ));
    let mut ui = egui::Ui::new(
        ctx.clone(),
        layer,
        id.with("contents"),
        text,
        rect.intersect(ctx.screen_rect()),
    );
    ui.set_enabled(enabled);
    ui.add(
        editor
            .id(id)
            .frame(false)
            .font(font)
            .margin(egui::Vec2::ZERO)
            .desired_width(text.width().max(1.0)),
    )
}
