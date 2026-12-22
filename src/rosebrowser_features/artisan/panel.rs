use bevy_egui::egui;

use super::*;
use crate::{
    resources::{UiSprite, UiSpriteSheetType, UiTheme},
    ui::{format_zulies, plain_slot_gesture, primary_drag_released, DragAndDropId},
};

pub(super) mod fallback;
#[cfg(feature = "rmlui")]
pub(super) mod rml;

pub(super) struct Inputs<'a> {
    pub(super) view: &'a View<'a>,
    pub(super) products: Option<&'a ProductDatabase>,
    pub(super) shop_title: Option<&'a str>,
    pub(super) owner: Option<&'a str>,
    pub(super) resources: &'a UiResources,
    pub(super) theme: UiTheme,
}

pub(super) struct Interaction<'a> {
    pub(super) windows: &'a mut UiStateWindows,
    pub(super) dnd: &'a mut UiStateDragAndDrop,
    pub(super) enabled: bool,
}

const CRAFT_SIZE: [f32; 2] = [530.0, 500.0];
const WORKSHOP_SIZE: [f32; 2] = [330.0, 375.0];
const INSCRIBE_SIZE: [f32; 2] = [320.0, 340.0];
const DISASSEMBLE_SIZE: [f32; 2] = [320.0, 380.0];
const SHOP_HINT: &str = "Customers bring materials and pay for each attempt, even if it fails. Your skill and stats set the odds; you earn Zuly and crafting EXP even while away.";
const OFFLINE_HINT: &str = "Keep this store open and return to character selection?";
const WAITING: &str = "Waiting for the server…";
const DISASSEMBLE_PREVIEW_LABEL: &str = "Possible materials (chance-based, up to):";

impl ArtisanDialog {
    fn key(self) -> &'static str {
        match self {
            Self::Workshop => "workshop",
            Self::Craft => "craft",
            Self::Inscribe => "inscribe",
            Self::Disassemble => "disassemble",
        }
    }

    fn title(self, owner: Option<&str>) -> String {
        match self {
            Self::Workshop => owner.map_or_else(
                || "Craft Shop".into(),
                |name| format!("{name}'s Craft Shop"),
            ),
            Self::Craft => "Crafting".into(),
            Self::Inscribe => "Write a Buff Scroll".into(),
            Self::Disassemble => "Disassemble".into(),
        }
    }
}

impl Interaction<'_> {
    fn inventory_drag(&self) -> Option<ItemSlot> {
        match self.dnd.dragged_item {
            Some(DragAndDropId::Inventory(slot))
                if self.enabled && self.windows.inventory_open && inventory_slot(slot) =>
            {
                Some(slot)
            }
            _ => None,
        }
    }

    fn drop_inventory(&mut self, ctx: &egui::Context, over_target: bool) -> Option<ItemSlot> {
        let source = self.inventory_drag()?;
        if over_target && ctx.input(|i| plain_slot_gesture(i.modifiers) && primary_drag_released(i))
        {
            self.dnd.dragged_item = None;
            Some(source)
        } else {
            None
        }
    }
}

fn skill_sprite(resources: &UiResources, skill: &SkillData) -> Option<UiSprite> {
    resources.get_sprite_by_index(UiSpriteSheetType::Skill, skill.icon_number as usize)
}

fn item_sprite(input: &Inputs<'_>, item: ItemReference) -> Option<UiSprite> {
    let data = input.view.data.items.get_base_item(item)?;
    input
        .resources
        .get_sprite_by_index(UiSpriteSheetType::Item, data.icon_index as usize)
}

struct OfferRow<'a> {
    skill: &'a SkillData,
    picked: bool,
    enabled: bool,
}

struct Workshop<'a> {
    live: bool,
    ready: bool,
    max_offers: usize,
    offers: Vec<OfferRow<'a>>,
    note: String,
}

impl<'a> Workshop<'a> {
    fn new(state: &mut ArtisanUi, input: &Inputs<'a>) -> Self {
        let view = input.view;
        let live = view.own_store.is_some();
        let ready = view.alive && !state.busy(ArtisanDialog::Workshop);
        let max_offers = SkillId::new(CRAFT_VENDING)
            .and_then(|id| view.skill_list.find_skill_level(&view.data.skills, id))
            .map_or(0, |(_, _, level)| (level as usize).min(u8::MAX as usize));
        if !live && ready {
            state.draft.offered.retain(|id| {
                view.known
                    .iter()
                    .any(|(_, skill)| skill.id == *id && is_make_skill(skill))
            });
        }
        let offers = view
            .known
            .iter()
            .filter_map(|(_, skill)| {
                let picked = state.draft.offered.contains(&skill.id);
                let duplicate_kind = view.known.iter().any(|(_, other)| {
                    other.item_make_number == skill.item_make_number
                        && state.draft.offered.contains(&other.id)
                });
                (is_make_skill(skill)
                    && (if live {
                        state.owns_workshop && picked
                    } else {
                        max_offers > 0
                    }))
                .then_some(OfferRow {
                    skill,
                    picked,
                    enabled: !live
                        && ready
                        && (picked || (state.draft.offered.len() < max_offers && !duplicate_kind)),
                })
            })
            .collect();
        let note = if let Some(store) = view.own_store {
            if state.confirm_offline {
                OFFLINE_HINT.into()
            } else if state.owns_workshop {
                let price = format_zulies(state.draft.price.parse().unwrap_or_default());
                format!("{} · {price} Zuly per craft", store.title)
            } else {
                format!("Open store: {}", store.title)
            }
        } else if max_offers == 0 {
            "Learn Craft Vending to open a craft shop.".into()
        } else {
            String::new()
        };
        Self {
            live,
            ready,
            max_offers,
            offers,
            note,
        }
    }

    fn show_fields(&self) -> bool {
        !self.live && self.max_offers > 0
    }

    fn editing(&self) -> bool {
        self.show_fields() && self.ready
    }

    fn offers_label(&self, state: &ArtisanUi) -> String {
        if self.live {
            "Crafts offered".into()
        } else {
            format!(
                "Crafts offered ({} / {})",
                state.draft.offered.len(),
                self.max_offers
            )
        }
    }

    fn toggle(&self, state: &mut ArtisanUi, skill: SkillId) {
        if let Some(row) = self
            .offers
            .iter()
            .find(|row| row.skill.id == skill && row.enabled)
        {
            if row.picked {
                state.draft.offered.retain(|id| *id != skill);
            } else {
                state.draft.offered.push(skill);
            }
        }
    }

    fn install(&self, state: &ArtisanUi, view: &View<'_>) -> Option<ClientMessage> {
        self.editing()
            .then(|| state.draft.request(&view.known, self.max_offers))
            .flatten()
    }
}

struct Craft<'a> {
    catalogue: Arc<catalogue::Catalogue>,
    category: usize,
    note: String,
    empty: &'static str,
    recipe: Option<Recipe<'a>>,
    ready: bool,
    can_pay: bool,
}

struct Recipe<'a> {
    selection: CraftSelection,
    skill_slot: Option<SkillSlot>,
    level: u32,
    cost: Option<i32>,
    rate: String,
    materials: Vec<MaterialRow<'a>>,
}

struct MaterialRow<'a> {
    label: String,
    stock: u32,
    quantity: u32,
    dungeon: bool,
    selected: Option<(Staged, &'a Item)>,
    choices: Vec<(ItemSlot, &'a Item)>,
}

impl MaterialRow<'_> {
    fn ratio(&self) -> f32 {
        self.stock.min(self.quantity) as f32 / self.quantity as f32
    }

    fn stock_label(&self) -> String {
        format!(
            "{} ({} / {})",
            self.label,
            self.stock.min(self.quantity),
            self.quantity
        )
    }

    fn choice(&self, slot: ItemSlot) -> Option<Staged> {
        self.choices.iter().find_map(|&(source, item)| {
            (source == slot).then_some(Staged {
                slot,
                item: item.get_item_reference(),
            })
        })
    }
}

impl<'a> Craft<'a> {
    fn new(state: &mut ArtisanUi, input: &Inputs<'a>) -> Self {
        let view = input.view;
        let ready = view.alive && view.own_store.is_none() && !state.busy(ArtisanDialog::Craft);
        let form = &mut state.craft;
        let shop = state.offer.as_ref();
        let can_pay = shop.is_none_or(|offer| offer.price.0 > 0 && view.inv.money >= offer.price);
        let note = shop.map_or_else(String::new, |offer| {
            let cost = format_zulies(offer.price.0);
            let title = input.shop_title.unwrap_or("Craft shop");
            let mut note = format!("{title}: {cost} Zuly per attempt");
            if !can_pay {
                note.push_str(" · Not enough Zuly.");
            }
            note
        });
        let items = &view.data.items;
        let catalogue = if let Some(products) = input.products {
            if form.catalogue.is_none() {
                let skills = match shop {
                    Some(offer) => offer
                        .skills
                        .iter()
                        .filter_map(|&id| view.data.skills.get_skill(id))
                        .filter(|skill| is_make_skill(skill))
                        .collect(),
                    None => form
                        .skill
                        .and_then(|(slot, _)| skill_at(slot, view.skill_list, view.data))
                        .into_iter()
                        .collect::<Vec<_>>(),
                };
                form.catalogue = Some(Arc::new(catalogue::build(items, products, &skills)));
            }
            Arc::clone(form.catalogue.as_ref().unwrap())
        } else {
            Arc::default()
        };
        let category = form.category;
        let recipe = form.recipe.and_then(|item| {
            let group = catalogue.groups.get(category)?;
            if !group.items.contains(&item) {
                return None;
            }
            let skill = view.data.skills.get_skill(group.skill)?;
            let product = recipe_for(items, input.products?, skill, item)?;
            let required = requirements(product)?;
            Some(Self::recipe(
                input, form, shop, skill, item, product, required, ready,
            ))
        });
        if form.recipe.is_some() && recipe.is_none() {
            form.reset_recipe();
        }
        let empty = if input.products.is_none() {
            "Recipes are unavailable without the server's Products catalogue (products.json)."
        } else if catalogue.has_locked_recipes {
            "No recipes unlocked yet — level up this craft skill to learn more."
        } else {
            "Nothing craftable here."
        };
        Self {
            catalogue,
            category,
            note,
            empty,
            recipe,
            ready,
            can_pay,
        }
    }

    fn recipes(&self) -> &[ItemReference] {
        self.catalogue
            .groups
            .get(self.category)
            .map_or(&[], |group| &group.items)
    }

    #[allow(clippy::too_many_arguments)]
    fn recipe(
        input: &Inputs<'a>,
        form: &mut CraftForm,
        shop: Option<&Offer>,
        skill: &SkillData,
        item: ItemReference,
        product: &ProductData,
        required: Vec<(Material, u32)>,
        ready: bool,
    ) -> Recipe<'a> {
        let view = input.view;
        let items = &view.data.items;
        let last = required.len() - 1;
        let materials = required
            .into_iter()
            .enumerate()
            .map(|(index, (material, quantity))| {
                let mut stock = 0u32;
                let choices: Vec<_> = inventory_items(view.inv)
                    .filter(|&(slot, item)| {
                        if !material.matches(items, item) {
                            return false;
                        }
                        stock = stock.saturating_add(item.get_quantity());
                        item.get_quantity() >= quantity
                            && !form.materials.iter().enumerate().any(|(i, other)| {
                                i != index && other.is_some_and(|other| other.slot == slot)
                            })
                    })
                    .collect();
                let selected = form.materials[index].and_then(|source| {
                    let item = view.inv.get_item(source.slot)?;
                    (item.get_item_reference() == source.item
                        && item.get_quantity() > 0
                        && material.matches(items, item))
                    .then_some((source, item))
                });
                form.materials[index] = selected.map(|(source, _)| source);
                MaterialRow {
                    label: material.label(items),
                    stock,
                    quantity,
                    dungeon: index == last && product.dungeon_ingredient.is_some(),
                    selected,
                    choices,
                }
            })
            .collect();
        let selection = CraftSelection {
            shop: shop.map(|offer| offer.shop),
            skill: skill.id,
            item,
            materials: form.materials,
        };
        let skill_slot = form.skill.map(|(slot, _)| slot);
        if ready {
            form.request_rate(selection, skill_slot, view.conn, view.now);
        }
        Recipe {
            selection,
            skill_slot,
            materials,
            level: items
                .get_base_item(item)
                .map_or(0, |data| data.craft_skill_level),
            cost: shop.is_none().then(|| base_mana(skill)),
            rate: form.rate_label(selection, view.now),
        }
    }

    fn make(&self) -> Option<ClientMessage> {
        let recipe = self.recipe.as_ref()?;
        let enough_materials = recipe.materials.iter().all(|row| {
            row.selected
                .is_some_and(|(_, item)| item.get_quantity() >= row.quantity)
        });
        (self.ready && self.can_pay && enough_materials)
            .then(|| recipe.selection.request(recipe.skill_slot, false))
            .flatten()
    }

    fn stage(&self, state: &mut ArtisanUi, index: usize, slot: Option<ItemSlot>) {
        if !self.ready {
            return;
        }
        if let Some(row) = self
            .recipe
            .as_ref()
            .and_then(|recipe| recipe.materials.get(index))
        {
            if slot.is_none() {
                state.craft.materials[index] = None;
            } else if let Some(source) = slot.and_then(|slot| row.choice(slot)) {
                state.craft.materials[index] = Some(source);
            }
        }
    }
}

struct Inscribe<'a> {
    blank_count: u32,
    buffs: Vec<(SkillSlot, &'a SkillData)>,
    ready: bool,
}

impl<'a> Inscribe<'a> {
    fn new(state: &mut ArtisanUi, view: &View<'a>) -> Self {
        let blank_count = state
            .blank
            .and_then(|slot| view.inv.get_item(slot))
            .filter(|item| blank_scroll(&view.data.items, item))
            .map_or(0, Item::get_quantity);
        let buffs: Vec<_> = view
            .known
            .iter()
            .copied()
            .filter(|(_, skill)| view.data.items.find_buff_scroll(skill.id).is_some())
            .collect();
        state.buff = state
            .buff
            .filter(|id| buffs.iter().any(|(_, skill)| skill.id == *id));
        let ready = blank_count > 0
            && view.alive
            && view.own_store.is_none()
            && !state.busy(ArtisanDialog::Inscribe);
        Self {
            blank_count,
            buffs,
            ready,
        }
    }

    fn note(&self) -> &'static str {
        if self.buffs.is_empty() {
            "You know no buff that can be written on a scroll. Muses and Clerics can write their buffs."
        } else {
            ""
        }
    }

    fn cost(&self, state: &ArtisanUi) -> String {
        self.buffs
            .iter()
            .find(|(_, skill)| Some(skill.id) == state.buff)
            .map_or_else(
                || "-".into(),
                |(_, skill)| format!("Cost: {} MP", base_mana(skill)),
            )
    }

    fn write(&self, state: &ArtisanUi) -> Option<ClientMessage> {
        let &(skill_slot, _) = self
            .buffs
            .iter()
            .find(|(_, skill)| Some(skill.id) == state.buff)?;
        self.ready.then_some(ClientMessage::InscribeBuffScroll {
            item_slot: state.blank?,
            skill_slot,
        })
    }
}

struct Disassemble {
    source: Option<DisassemblySource>,
    preview: Option<breakup_preview::Preview>,
    ready: bool,
}

impl Disassemble {
    fn new(state: &mut ArtisanUi, input: &Inputs<'_>) -> Self {
        let source = state.breakup_source;
        let view = input.view;
        let ready = view.alive
            && view.own_store.is_none()
            && !state.busy(ArtisanDialog::Disassemble)
            && source.is_some();
        let preview = state.breakup_item.as_ref().and_then(|(slot, item)| {
            (view.inv.get_item(*slot) == Some(item)).then_some(())?;
            Self::preview(source?, input, item)
        });
        if preview.is_none() {
            state.breakup_item = None;
        }
        Self {
            source,
            preview,
            ready,
        }
    }

    fn at_npc(source: DisassemblySource) -> bool {
        matches!(source, DisassemblySource::Npc(_))
    }

    fn preview(
        source: DisassemblySource,
        input: &Inputs<'_>,
        item: &Item,
    ) -> Option<breakup_preview::Preview> {
        breakup_preview::preview(
            &input.view.data.items,
            input.products,
            item,
            Self::at_npc(source),
        )
    }

    fn valid_target<'a>(&self, input: &Inputs<'a>, slot: ItemSlot) -> Option<&'a Item> {
        if !self.ready || !inventory_slot(slot) {
            return None;
        }
        let item = input.view.inv.get_item(slot)?;
        Self::preview(self.source?, input, item)?;
        Some(item)
    }

    fn can_stage(&self, input: &Inputs<'_>, slot: ItemSlot) -> bool {
        self.valid_target(input, slot).is_some()
    }

    fn select(&self, state: &mut ArtisanUi, input: &Inputs<'_>, slot: Option<ItemSlot>) {
        if !self.ready {
            return;
        }
        if let Some(slot) = slot {
            if let Some(item) = self.valid_target(input, slot) {
                state.breakup_item = Some((slot, item.clone()));
            }
        } else {
            state.breakup_item = None;
        }
    }

    fn note(&self, input: &Inputs<'_>) -> String {
        if let Some(preview) = &self.preview {
            let warning = if preview.gem {
                "The gem can lose a grade or be destroyed; the equipment is kept."
            } else {
                "The equipment will be destroyed. Recovered materials are not guaranteed."
            };
            let cost = if self.source.is_some_and(Self::at_npc) {
                format!("{} Zuly", format_zulies(i64::from(preview.cost)))
            } else {
                format!("{} MP", preview.cost)
            };
            return format!("Cost: {cost}. {warning}");
        }
        if input.products.is_none() {
            "Without Products, only socketed gem extraction is available.".into()
        } else {
            String::new()
        }
    }

    fn action_label(&self) -> &'static str {
        if self.preview.as_ref().is_some_and(|preview| preview.gem) {
            "Extract Gem"
        } else {
            "Disassemble"
        }
    }

    fn request(&self, state: &ArtisanUi) -> Option<ClientMessage> {
        let (slot, _) = state.breakup_item.as_ref()?;
        (self.ready && self.preview.is_some()).then_some(self.source?.request(*slot))
    }
}

fn disassembly_material_label(
    items: &ItemDatabase,
    gem: bool,
    item: ItemReference,
    quantity: u32,
) -> String {
    let name = item_label(items, item);
    if gem {
        name
    } else {
        format!("{name} (~{quantity})")
    }
}

fn status(state: &ArtisanUi, dialog: ArtisanDialog) -> Option<&'static str> {
    let submission = &state.submissions[dialog as usize];
    if submission.pending.is_some() {
        Some(WAITING)
    } else {
        submission.status
    }
}
