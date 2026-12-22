use std::collections::{HashMap, HashSet};

use bevy::prelude::{DetectChanges, Entity, EventWriter, Local, Query, Res, ResMut, With, World};
use bevy_egui::{egui, EguiContexts};
use rose_data::{
    AbilityType, JobClassDatabase, JobClassId, JobId, SkillData, SkillDatabase, SkillId,
};
use rose_game_common::{
    components::{CharacterInfo, SkillList, SkillSlot},
    messages::client::ClientMessage,
};

use crate::{
    components::PlayerCharacter,
    events::MessageBoxEvent,
    resources::{GameConnection, GameData, UiResources, UiSpriteSheetType},
    ui::{
        rose_style,
        tooltips::{PlayerTooltipQuery, PlayerTooltipQueryItem, SkillTooltipType},
        ui_add_skill_tooltip, UiStateWindows,
    },
};

use super::ui_skill_list_system::draw_skill_upgrade;

#[cfg(feature = "rmlui")]
use std::fmt::Write;
#[cfg(feature = "rmlui")]
use {
    super::{ui_drag_and_drop_system::ui_modal_open, ui_skill_list_system::SkillUpgrade},
    crate::rmlui::{push_escaped_text, Panel, RmlUiPort, SlotVisual},
};

struct SkillTreeClass {
    job_class_row: u16,
    roots: &'static [&'static [u16]],
}

// The web dialog names these mastery tabs and puts two standalone class skills
// in the closest tab. All actual nodes and links come from the skill catalog.
const CLASSES: &[SkillTreeClass] = &[
    SkillTreeClass {
        job_class_row: 41,
        roots: &[&[201], &[231], &[271], &[291]],
    },
    SkillTreeClass {
        job_class_row: 42,
        roots: &[&[801], &[821], &[841], &[861, 1151]],
    },
    SkillTreeClass {
        job_class_row: 43,
        roots: &[&[1401], &[1421], &[1461]],
    },
    SkillTreeClass {
        job_class_row: 44,
        roots: &[&[2001], &[2141], &[2021], &[2081, 2641]],
    },
];

fn skill_tree_class(job_classes: &JobClassDatabase, job: u16) -> Option<&'static SkillTreeClass> {
    let job = JobId::new(job);
    CLASSES.iter().find(|class| {
        JobClassId::new(class.job_class_row)
            .and_then(|id| job_classes.get(id))
            .is_some_and(|class| class.jobs.contains(&job))
    })
}

pub(super) fn has_skill_tree(job_classes: &JobClassDatabase, job: u16) -> bool {
    skill_tree_class(job_classes, job).is_some()
}

struct SkillBranch {
    root: SkillId,
    nodes: Vec<(SkillId, usize)>,
}

#[derive(Default)]
pub struct UiStateSkillTree {
    class_row: Option<u16>,
    branches: Vec<SkillBranch>,
    selected: usize,
}

fn is_tree_family(skill: &SkillData) -> bool {
    skill.base_skill_id == Some(skill.id) && skill.level == 1 && (1..=3).contains(&skill.page)
}

fn build_branches(skills: &SkillDatabase, class: &SkillTreeClass) -> Vec<SkillBranch> {
    let mut children = HashMap::<SkillId, Vec<SkillId>>::new();
    for skill in skills.iter().filter(|skill| is_tree_family(skill)) {
        for &(parent, _) in &skill.required_skills {
            children.entry(parent).or_default().push(skill.id);
        }
    }
    for siblings in children.values_mut() {
        siblings.sort_unstable_by_key(|skill| skill.get());
    }

    class
        .roots
        .iter()
        .filter_map(|roots| {
            let root = SkillId::new(*roots.first()?)?;
            if !skills.get_skill(root).is_some_and(is_tree_family) {
                return None;
            }
            let mut pending = roots
                .iter()
                .rev()
                .filter_map(|&seed| {
                    let id = SkillId::new(seed)?;
                    skills
                        .get_skill(id)
                        .filter(|skill| is_tree_family(skill))
                        .map(|_| (id, 0))
                })
                .collect::<Vec<_>>();
            let mut nodes = Vec::new();
            let mut seen = HashSet::new();
            while let Some((id, depth)) = pending.pop() {
                // A skill can have multiple prerequisites. Show it once per tab.
                if !seen.insert(id) {
                    continue;
                }
                nodes.push((id, depth));
                if let Some(children) = children.get(&id) {
                    pending.extend(children.iter().rev().map(|&child| (child, depth + 1)));
                }
            }
            Some(SkillBranch { root, nodes })
        })
        .collect()
}

type OwnedSkills<'a> = HashMap<SkillId, (SkillSlot, &'a SkillData)>;

fn owned_skills<'a>(skills: &'a SkillDatabase, skill_list: &SkillList) -> OwnedSkills<'a> {
    let mut owned = OwnedSkills::new();
    for page in &skill_list.pages {
        for (index, id) in page.skills.iter().enumerate() {
            let Some(skill) = id.and_then(|id| skills.get_skill(id)) else {
                continue;
            };
            let base = skill.base_skill_id.unwrap_or(skill.id);
            if !owned
                .get(&base)
                .is_some_and(|(_, current)| current.level >= skill.level)
            {
                owned.insert(base, (SkillSlot(page.page_type, index), skill));
            }
        }
    }
    owned
}

fn lock_reason(
    skill: &SkillData,
    job: u16,
    owned: &OwnedSkills,
    skills: &SkillDatabase,
    job_classes: &JobClassDatabase,
) -> Option<String> {
    let Some(class) = skill.required_job_class.and_then(|id| job_classes.get(id)) else {
        return Some("No learnable job class in the catalog.".to_owned());
    };
    if !class.jobs.contains(&JobId::new(job)) {
        return Some(if class.name.is_empty() {
            "Requires a different job.".to_owned()
        } else {
            format!("Requires {}.", class.name)
        });
    }
    for &(required, level) in &skill.required_skills {
        if !owned
            .get(&required)
            .is_some_and(|(_, learned)| learned.level >= level.max(1) as u32)
        {
            let name = skills.get_skill(required).map_or_else(
                || format!("skill #{}", required.get()),
                |required| required.name.to_owned(),
            );
            return Some(format!("Requires {name} Lv. {}.", level.max(1)));
        }
    }
    None
}

fn learn_disabled_reason(
    player: &PlayerTooltipQueryItem,
    skill: &SkillData,
    connected: bool,
) -> Option<String> {
    if !connected {
        return Some("Not connected.".to_owned());
    }
    // As on the web, level and points affect the Learn button, not whether
    // the branch is unlocked. The server still checks all learning requirements.
    let required_level = skill
        .required_ability
        .iter()
        .filter_map(|&(ability, value)| {
            (ability == AbilityType::Level).then_some(value.max(0) as u32)
        })
        .max()
        .unwrap_or(0);
    if player.level.level < required_level {
        Some(format!("Requires character level {required_level}."))
    } else if player.skill_points.points < skill.learn_point_cost {
        Some(format!(
            "Not enough skill points (need {} SP).",
            skill.learn_point_cost
        ))
    } else {
        None
    }
}

fn confirm_learn(skill: &SkillData, player_entity: Entity, job: u16) -> MessageBoxEvent {
    let skill_id = skill.id;
    MessageBoxEvent::Show {
        message: format!("Learn {} for {} SP?", skill.name, skill.learn_point_cost),
        modal: true,
        ok: Some(Box::new(move |commands| {
            commands.add(move |world: &mut World| {
                if world.get::<PlayerCharacter>(player_entity).is_some()
                    && world
                        .get::<CharacterInfo>(player_entity)
                        .is_some_and(|info| info.job == job)
                {
                    if let Some(connection) = world.get_resource::<GameConnection>() {
                        connection
                            .client_message_tx
                            .send(ClientMessage::LearnSkill { skill_id })
                            .ok();
                    }
                }
            });
        })),
        cancel: Some(Box::new(|_| {})),
    }
}

#[cfg(feature = "rmlui")]
const TREE_SCROLL: &str = "skill-tree-scroll";

#[cfg(feature = "rmlui")]
const BRANCH_TABS: [&str; 4] = [
    "skill-tree-branch-0",
    "skill-tree-branch-1",
    "skill-tree-branch-2",
    "skill-tree-branch-3",
];

#[cfg(feature = "rmlui")]
fn close_tree_nodes(markup: &mut String, previous: usize, depth: usize) {
    markup.push_str("</div>");
    for _ in depth..previous {
        markup.push_str("</div></div>");
    }
}

#[cfg(feature = "rmlui")]
#[allow(clippy::too_many_arguments)]
fn draw_rml_skill_tree(
    ctx: &egui::Context,
    panel: &mut Panel,
    open: &mut bool,
    enabled: bool,
    state: &mut UiStateSkillTree,
    player_entity: Entity,
    player: &PlayerTooltipQueryItem,
    game_data: &GameData,
    ui_resources: &UiResources,
    connection: Option<&GameConnection>,
    messages: &mut EventWriter<MessageBoxEvent>,
) {
    let clicks = panel.take_clicks();
    let clicked = |id: &str| enabled && clicks.iter().any(|click| click == id);
    if clicked("skill-tree-close") {
        panel.visible = false;
        *open = false;
        return;
    }
    panel.visible = true;
    panel.set_text(
        "skill-tree-points",
        format!("Skill Points: {}", player.skill_points.points),
    );
    for (index, id) in BRANCH_TABS.into_iter().enumerate() {
        let branch = state.branches.get(index);
        panel.set_class(id, "progression-hidden", branch.is_none());
        if let Some(skill) = branch.and_then(|branch| game_data.skills.get_skill(branch.root)) {
            panel.set_text(format!("{id}-label"), skill.name);
            if clicked(id) {
                state.selected = index;
            }
        }
    }
    for (index, id) in BRANCH_TABS.into_iter().enumerate() {
        panel.set_class(id, "active", index == state.selected);
        panel.set_class(
            format!("skill-tree-pane-{index}"),
            "progression-hidden",
            index != state.selected,
        );
    }

    let content = format!("skill-tree-nodes-{}", state.selected);
    let Some(branch) = state.branches.get(state.selected) else {
        panel.set_structure(&content, "<div class=\"progression-empty\">No mastery branches found in the skill catalog.</div>".into(), Vec::new());
        return;
    };
    let job = player.character_info.job;
    let owned = owned_skills(&game_data.skills, player.skill_list);
    let mut markup = String::new();
    let mut previous_depth = None;
    let root = branch.root.get();
    for &(id, depth) in &branch.nodes {
        let Some(base) = game_data.skills.get_skill(id) else {
            continue;
        };
        let learned = owned.get(&id).copied();
        let displayed = learned.map_or(base, |(_, skill)| skill);
        let locked = learned
            .is_none()
            .then(|| lock_reason(base, job, &owned, &game_data.skills, &game_data.job_class))
            .flatten();
        let style = if learned.is_some() {
            "tree-learnt"
        } else if locked.is_some() {
            "tree-locked"
        } else {
            "tree-available"
        };
        let row = format!("skill-tree-node-{root}-{}", id.get());
        let icon = format!("{row}-icon");
        if let Some(previous) = previous_depth {
            if depth > previous {
                // The catalog walk is preorder. Descendants stay in their parent's inner container.
                debug_assert_eq!(depth, previous + 1);
                markup.push_str("<div class=\"tree-children\">");
            } else {
                close_tree_nodes(&mut markup, previous, depth);
            }
        }
        previous_depth = Some(depth);
        let _ = write!(markup, "<div class=\"tree-node\"><div id=\"{row}\" class=\"tree-row {style}\"><div id=\"{icon}\" class=\"progression-slot tree-slot\">");
        let sprite = ui_resources
            .get_sprite_by_index(UiSpriteSheetType::Skill, displayed.icon_number as usize);
        let image = format!("{row}-image");
        let _ = write!(markup, "<div id=\"{image}\" class=\"progression-art\"/>");
        if sprite.is_none() {
            let _ = write!(
                markup,
                "<div class=\"progression-art-fallback\">#{}</div>",
                displayed.id.get()
            );
        }
        panel.set_slot(
            image,
            SlotVisual {
                sprite,
                ..Default::default()
            },
        );

        let mut plus = |id: &str, can_request: bool, learn: bool, hint: String| {
            let style = if learn { " progression-learn" } else { "" };
            let _ = write!(markup, "<div id=\"{id}\" class=\"progression-button progression-plus{style}\"><div class=\"progression-button-label\">+</div></div>");
            panel.set_class(id, "disabled", !can_request);
            if enabled && panel.hovered_in_scroll(ctx, id, TREE_SCROLL) {
                egui::show_tooltip_at_pointer(ctx, egui::Id::new(id), |ui| {
                    ui.label(hint);
                });
            }
            can_request && clicked(id)
        };
        if let Some((slot, learned)) = learned {
            if let Some(upgrade) = SkillUpgrade::next(&game_data.skills, learned) {
                let id = format!("skill-tree-upgrade-{root}-{}", learned.id.get());
                let connected = connection.is_some();
                if plus(
                    &id,
                    upgrade.enabled(player.skill_points, connected),
                    false,
                    upgrade.hint(player.skill_points, connected),
                ) {
                    upgrade.request(slot, player.skill_points, connection);
                }
            }
        } else if locked.is_none() {
            let reason = learn_disabled_reason(player, base, connection.is_some());
            let can_request = reason.is_none();
            let id = format!("skill-tree-learn-{root}-{}", base.id.get());
            if plus(
                &id,
                can_request,
                true,
                reason.unwrap_or_else(|| format!("Learn ({} SP)", base.learn_point_cost)),
            ) {
                messages.send(confirm_learn(base, player_entity, job));
            }
        }
        markup.push_str("</div><div class=\"tree-info\"><div class=\"tree-name\">");
        push_escaped_text(&mut markup, displayed.name);
        markup.push_str("</div><div class=\"tree-level\">");
        if let Some((_, learned)) = learned {
            let _ = write!(markup, "Lv. {}", learned.level);
        } else {
            markup.push_str(if locked.is_some() {
                "Locked"
            } else {
                "Not learnt"
            });
        }
        markup.push_str("</div></div></div>");
        if enabled
            && (panel.hovered_in_scroll(ctx, &row, TREE_SCROLL)
                || panel.hovered_in_scroll(ctx, &icon, TREE_SCROLL))
        {
            egui::show_tooltip_at_pointer(ctx, egui::Id::new(&row), |ui| {
                ui_add_skill_tooltip(
                    ui,
                    SkillTooltipType::Extra,
                    game_data,
                    Some(player),
                    displayed.id,
                );
                if let Some(reason) = locked {
                    ui.weak(reason);
                }
            });
        }
    }
    if let Some(depth) = previous_depth {
        close_tree_nodes(&mut markup, depth, 0);
    }
    panel.set_structure(&content, markup, Vec::new());
}

pub fn ui_skill_tree_system(
    mut egui_context: EguiContexts,
    mut state: Local<UiStateSkillTree>,
    mut windows: ResMut<UiStateWindows>,
    mut messages: EventWriter<MessageBoxEvent>,
    query_player: Query<(Entity, PlayerTooltipQuery), With<PlayerCharacter>>,
    game_data: Res<GameData>,
    ui_resources: Res<UiResources>,
    game_connection: Option<Res<GameConnection>>,
    #[cfg(feature = "rmlui")] mut rml_port: Option<ResMut<RmlUiPort>>,
) {
    #[cfg(feature = "rmlui")]
    let mut rml_port = rml_port.as_deref_mut().filter(|port| port.skill_tree.ready);
    let Some((player_entity, player)) = query_player
        .get_single()
        .ok()
        .filter(|_| windows.skill_tree_open)
    else {
        #[cfg(feature = "rmlui")]
        if let Some(port) = rml_port {
            port.skill_tree.visible = false;
            port.skill_tree.take_clicks();
        }
        return;
    };
    let job = player.character_info.job;
    let Some(class) = skill_tree_class(&game_data.job_class, job) else {
        windows.skill_tree_open = false;
        #[cfg(feature = "rmlui")]
        if let Some(port) = rml_port {
            port.skill_tree.visible = false;
            port.skill_tree.take_clicks();
        }
        return;
    };
    if state.class_row != Some(class.job_class_row) || game_data.is_changed() {
        *state = UiStateSkillTree {
            class_row: Some(class.job_class_row),
            branches: build_branches(&game_data.skills, class),
            selected: 0,
        };
        #[cfg(feature = "rmlui")]
        if let Some(port) = rml_port.as_deref_mut() {
            port.skill_tree.take_clicks();
        }
    }
    let connection = game_connection
        .as_deref()
        .filter(|connection| !connection.client_message_tx.is_closed());

    let ctx = egui_context.ctx_mut();
    #[cfg(feature = "rmlui")]
    if let Some(port) = rml_port {
        let enabled = !ui_modal_open(ctx, &windows) && !port.native_pointer_blocked();
        draw_rml_skill_tree(
            ctx,
            &mut port.skill_tree,
            &mut windows.skill_tree_open,
            enabled,
            &mut state,
            player_entity,
            &player,
            &game_data,
            &ui_resources,
            connection,
            &mut messages,
        );
        return;
    }

    egui::Window::new("Skill Tree")
        .frame(rose_style::panel())
        .open(&mut windows.skill_tree_open)
        .collapsible(false)
        .default_width(510.0)
        .show(ctx, |ui| {
            ui.label(format!("Skill Points: {}", player.skill_points.points));
            ui.horizontal_wrapped(|ui| {
                let mut selected = state.selected;
                for (index, branch) in state.branches.iter().enumerate() {
                    if let Some(root) = game_data.skills.get_skill(branch.root) {
                        ui.selectable_value(&mut selected, index, root.name);
                    }
                }
                state.selected = selected;
            });
            ui.separator();
            let Some(branch) = state.branches.get(state.selected) else {
                ui.weak("No mastery branches found in the skill catalog.");
                return;
            };
            let owned = owned_skills(&game_data.skills, player.skill_list);
            egui::ScrollArea::vertical()
                .id_source(branch.root)
                .max_height(380.0)
                .show(ui, |ui| {
                    for &(id, depth) in &branch.nodes {
                        let Some(base) = game_data.skills.get_skill(id) else {
                            continue;
                        };
                        let learned = owned.get(&id).copied();
                        let displayed = learned.map_or(base, |(_, skill)| skill);
                        let locked = if learned.is_none() {
                            lock_reason(base, job, &owned, &game_data.skills, &game_data.job_class)
                        } else {
                            None
                        };
                        ui.push_id(id, |ui| {
                            ui.horizontal(|ui| {
                                ui.add_space(depth as f32 * 14.0);
                                if let Some(sprite) = ui_resources.get_sprite_by_index(
                                    UiSpriteSheetType::Skill,
                                    displayed.icon_number as usize,
                                ) {
                                    ui.add(
                                        egui::Image::new(sprite.texture_id, egui::vec2(30.0, 30.0))
                                            .uv(sprite.uv)
                                            .tint(if locked.is_some() {
                                                egui::Color32::GRAY
                                            } else {
                                                egui::Color32::WHITE
                                            }),
                                    );
                                }
                                let label = if locked.is_some() {
                                    egui::RichText::new(displayed.name).weak()
                                } else {
                                    egui::RichText::new(displayed.name)
                                };
                                ui.label(label).on_hover_ui(|ui| {
                                    ui_add_skill_tooltip(
                                        ui,
                                        SkillTooltipType::Extra,
                                        &game_data,
                                        Some(&player),
                                        displayed.id,
                                    );
                                });
                                if let Some((slot, learned)) = learned {
                                    ui.weak(format!("Lv. {}", learned.level));
                                    draw_skill_upgrade(
                                        ui,
                                        learned,
                                        slot,
                                        player.skill_points,
                                        &game_data,
                                        connection,
                                    );
                                } else if let Some(reason) = locked {
                                    ui.weak("Locked").on_hover_text(reason);
                                } else {
                                    let reason =
                                        learn_disabled_reason(&player, base, connection.is_some());
                                    if ui
                                        .add_enabled(
                                            reason.is_none(),
                                            rose_style::button(format!(
                                                "Learn ({} SP)",
                                                base.learn_point_cost
                                            )),
                                        )
                                        .on_disabled_hover_text(reason.unwrap_or_default())
                                        .clicked()
                                    {
                                        messages.send(confirm_learn(base, player_entity, job));
                                    }
                                }
                            });
                        });
                    }
                });
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::ui_skill_list_system::next_skill_rank;
    use rose_data_json::{
        full_catalog_to_job_class_database, full_catalog_to_skill_database,
        full_catalog_to_string_database,
    };
    use rose_game_common::components::SkillPage;
    use std::{fs::File, io::BufReader, path::Path, sync::Arc};

    fn catalog<T: serde::de::DeserializeOwned>(name: &str) -> T {
        let dir =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../rose-offline/rose-data-json/content");
        serde_json::from_reader(BufReader::new(File::open(dir.join(name)).unwrap())).unwrap()
    }

    #[test]
    fn native_tree_reads_web_catalog_roots_edges_and_ranks() {
        let strings = Arc::new(full_catalog_to_string_database(catalog(
            "string_tables.json",
        )));
        let skills = full_catalog_to_skill_database(catalog("skills.json"), strings.clone());
        let jobs = full_catalog_to_job_class_database(catalog("job_classes.json"), strings);
        let id = |number| SkillId::new(number).unwrap();

        assert!(!has_skill_tree(&jobs, 0));
        assert!(!has_skill_tree(&jobs, 199));
        let soldier = skill_tree_class(&jobs, 131).unwrap();
        assert_eq!(soldier.job_class_row, 41);
        let branches = build_branches(&skills, soldier);
        assert_eq!(branches.len(), 4);
        assert_eq!(branches[0].nodes[0], (id(201), 0));
        assert!(branches[0].nodes.contains(&(id(301), 1)));
        assert!(!branches[0].nodes.iter().any(|&(node, _)| node == id(202)));
        for branch in &branches {
            let distinct: HashSet<_> = branch.nodes.iter().map(|&(node, _)| node).collect();
            assert_eq!(distinct.len(), branch.nodes.len());
        }
        let muse = skill_tree_class(&jobs, 222).unwrap();
        assert!(build_branches(&skills, muse)[3]
            .nodes
            .contains(&(id(1151), 0)));
        for class in CLASSES {
            let group = jobs
                .get(JobClassId::new(class.job_class_row).unwrap())
                .unwrap();
            let covered: HashSet<_> = build_branches(&skills, class)
                .into_iter()
                .flat_map(|branch| branch.nodes)
                .map(|(id, _)| id)
                .collect();
            for skill in skills.iter().filter(|skill| is_tree_family(skill)) {
                if skill
                    .required_job_class
                    .and_then(|id| jobs.get(id))
                    .is_some_and(|required| {
                        required.jobs.iter().any(|job| group.jobs.contains(job))
                    })
                {
                    assert!(
                        covered.contains(&skill.id),
                        "Class skill omitted: {}",
                        skill.name
                    );
                }
            }
        }

        let rank_one = skills.get_skill(id(201)).unwrap();
        assert_eq!(next_skill_rank(&skills, rank_one).unwrap().id, id(202));
        assert!(next_skill_rank(&skills, skills.get_skill(id(210)).unwrap()).is_none());
        let heavy_attack = skills.get_skill(id(301)).unwrap();
        let mut player_skills = SkillList {
            pages: vec![SkillPage::new(rank_one.page, 3)],
        };
        assert!(lock_reason(
            heavy_attack,
            111,
            &owned_skills(&skills, &player_skills),
            &skills,
            &jobs
        )
        .is_some());
        player_skills.pages[0].skills = vec![Some(rank_one.id), None, Some(id(202))];
        let owned = owned_skills(&skills, &player_skills);
        assert_eq!(owned[&id(201)].0 .1, 2);
        assert_eq!(owned[&id(201)].1.level, 2);
        assert!(lock_reason(heavy_attack, 111, &owned, &skills, &jobs).is_none());
        assert!(lock_reason(heavy_attack, 211, &owned, &skills, &jobs).is_some());
    }
}
