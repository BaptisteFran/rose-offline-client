use super::*;

const SKILL: &str = "skills-slot-0-0-123";
const UPGRADE: &str = "skills-upgrade-0-0-123";
const CLIPPED_SKILL: &str = "skills-slot-0-28-124";
const TREE_ICON: &str = "skill-tree-node-201-301-icon";
const LEARN: &str = "skill-tree-learn-201-301";
const SKILL_CELL: [f32; 2] = [208.0, 8.0];
const CLIPPED_CELL: [f32; 2] = [208.0, 48.0];
const TREE_CELL: [f32; 2] = [208.0, 88.0];

fn publish(port: &mut RmlUiPort) {
    let profile = &mut port.character_info;
    profile.set_text("character-name", "<Aria & Co.> {{display}}");
    profile.set_text("character-job", "Soldier");
    profile.set_text("character-union", "Righteous Crusaders");
    profile.set_text("character-str-value", "35 (+12)");
    profile.set_text("character-str-cost", "7");

    profile.set_unsigned_meter("character-hp", 25, 100);
    profile.set_unsigned_meter("character-exp", 187_000, 600_000);

    let skills = &mut port.skills;
    skills.set_text("skills-points", "Skill Points: 17");
    skills.set_text("skills-selected-name", "Heavy Attack (Lv. 1)");
    skills.set_text("skills-selected-status", "Cooldown: 1.5s");
    skills.set_markup(
        "skills-selected-costs",
        "<span class=\"skill-cost unmet\">MP 15</span>",
    );
    let mut grid = format!("<div id=\"{SKILL}\" class=\"progression-slot skill-grid-slot active\"><div id=\"{SKILL}-image\" class=\"progression-art\"/><div class=\"progression-rank\">Lv. 1</div><div id=\"{UPGRADE}\" class=\"progression-button progression-plus\"><div class=\"progression-button-label\">+</div></div></div>");
    for _ in 1..28 {
        grid.push_str("<div class=\"progression-slot skill-grid-slot empty\"/>");
    }
    let _ = write!(grid, "<div id=\"{CLIPPED_SKILL}\" class=\"progression-slot skill-grid-slot\"><div id=\"{CLIPPED_SKILL}-image\" class=\"progression-art\"/></div>");
    skills.set_structure(
        "skills-grid-0",
        grid,
        [SKILL, UPGRADE, CLIPPED_SKILL].map(String::from).to_vec(),
    );
    for (id, cell) in [(SKILL, SKILL_CELL), (CLIPPED_SKILL, CLIPPED_CELL)] {
        skills.set_slot(
            format!("{id}-image"),
            SlotVisual {
                sprite: Some(sprite(cell)),
                ..Default::default()
            },
        );
    }

    let tree = &mut port.skill_tree;
    tree.set_text("skill-tree-points", "Skill Points: 17");
    tree.set_text("skill-tree-branch-0-label", "Weapon Mastery");
    tree.set_text("skill-tree-branch-1-label", "Physical Training");
    tree.set_class("skill-tree-branch-0", "active", true);
    tree.set_class("skill-tree-branch-2", "progression-hidden", true);
    tree.set_class("skill-tree-branch-3", "progression-hidden", true);
    tree.set_structure("skill-tree-nodes-0", format!(r#"
        <div class="tree-node">
          <div class="tree-row tree-learnt" id="skill-tree-node-201-201"><div class="progression-slot tree-slot"/><div class="tree-info"><div class="tree-name">Weapon Mastery</div><div class="tree-level">Lv. 2</div></div></div>
          <div id="skill-tree-connector" class="tree-children">
            <div class="tree-node"><div class="tree-row tree-available"><div id="{TREE_ICON}" class="progression-slot tree-slot"><div id="tree-fixture-image" class="progression-art"/><div id="{LEARN}" class="progression-button progression-plus progression-learn"><div class="progression-button-label">+</div></div></div><div class="tree-info"><div class="tree-name">Heavy Attack</div><div class="tree-level">Not learnt</div></div></div></div>
          </div>
        </div>"#), ["skill-tree-node-201-201", "skill-tree-connector", TREE_ICON, LEARN].map(String::from).to_vec());
    tree.set_slot(
        "tree-fixture-image",
        SlotVisual {
            sprite: Some(sprite(TREE_CELL)),
            ..Default::default()
        },
    );
}

pub(super) fn check_panels(host: &mut Host) {
    use Kind::{CharacterInfo, SkillTree, Skills};
    publish(&mut host.port);
    let panels = [
        (
            CharacterInfo,
            "character-window",
            "character-titlebar",
            "character-close",
            "character-str-value",
        ),
        (
            Skills,
            "skills-window",
            "skills-titlebar",
            "skills-close",
            "skills-selected-name",
        ),
        (
            SkillTree,
            "skill-tree-window",
            "skill-tree-titlebar",
            "skill-tree-close",
            "skill-tree-branch-0-label",
        ),
    ];
    for height in [REGULAR, SHORT] {
        host.height = height;
        for dpi in [1.0, 2.0] {
            host.dpi = dpi;
            for (kind, window, title, close, value) in panels {
                kind.panel(&mut host.port).visible = true;
                let output = host.frame([]);
                let window = host.rect(kind, window);
                let rect = host.rect(kind, title);
                assert!(host.screen().contains_rect(window.shrink(1.0)));
                assert!(window.contains_rect(rect));
                near(rect.height(), 48.0, title);
                near(host.rect(kind, close).width(), 44.0, close);
                assert!(
                    surface_alpha_at(&output, rect.left_top() + egui::vec2(12.0, 10.0)) >= 225.0,
                    "{title} has no Modern chrome"
                );
                for id in [title, close, value] {
                    assert!(
                        has_glyphs(host, &output, host.rect(kind, id)),
                        "{id} at {dpi}×, height {height} did not paint text"
                    );
                }
                match kind {
                    CharacterInfo => {
                        let gauge = host.rect(kind, "character-hp");
                        near(
                            host.rect(kind, "character-hp-fill").width(),
                            (gauge.width() - 2.0) * 0.25,
                            "Character HP fraction",
                        );
                    }
                    Skills => {
                        let (quad, clip) = atlas_quad(&output, SKILL_CELL);
                        near(quad.width(), 38.0, "Skills icon");
                        assert!(clip.contains(quad.center()));
                        assert!(has_glyphs(host, &output, host.rect(kind, UPGRADE)));
                        host.click(kind, SKILL);
                        host.expect_click(None); // only the native hit-only icon handler can activate this
                        host.click(kind, UPGRADE);
                        host.expect_click(Some((kind, UPGRADE)));
                    }
                    SkillTree => {
                        let (quad, clip) = atlas_quad(&output, TREE_CELL);
                        let root = host.rect(kind, "skill-tree-node-201-201");
                        near(quad.left() - root.left(), 42.0, "web tree child indent");
                        assert!(clip.contains(quad.center()));
                        host.click(kind, LEARN);
                        host.expect_click(Some((kind, LEARN)));
                    }
                    _ => unreachable!(),
                }
                host.click(kind, close);
                host.expect_click(Some((kind, close)));
                kind.panel(&mut host.port).visible = false;
            }
        }
    }
    assert!(host
        .markup(CharacterInfo, "character-name")
        .contains("&lt;Aria &amp; Co.&gt;"));
    check_scroll(host);
    check_stacking_and_drag(host);
    for (kind, ..) in panels {
        kind.panel(&mut host.port).visible = false;
    }
    host.height = REGULAR;
    host.frame([]);
}

#[test]
fn character_exp_checkbox_renders_without_font_glyphs() {
    use Kind::CharacterInfo;
    let _guard = HOST_LOCK.lock().unwrap_or_else(|err| err.into_inner());
    let mut host = Host::new(&[CharacterInfo]);
    host.port.character_info.visible = true;
    for (theme, color) in [
        (UiTheme::Modern, egui::Color32::from_rgb(0xdf, 0xce, 0x9b)),
        (UiTheme::Classic, egui::Color32::WHITE),
    ] {
        host.port.theme = theme;
        for dpi in [1.0, 2.0] {
            host.dpi = dpi;
            for checked in [false, true, false] {
                host.port
                    .character_info
                    .set_class("character-exp-toggle", "checked", checked);
                let output = host.frame([]);
                let interior = host.rect(CharacterInfo, "character-exp-check").shrink(2.0);
                let state = format!("{theme:?} at {dpi}×, checked={checked}");
                assert!(
                    !has_glyphs(&host, &output, interior),
                    "checkbox contains text: {state}"
                );
                assert_eq!(
                    has_untextured_color(&output, interior, color),
                    checked,
                    "{state}"
                );
                if checked {
                    let pos = host.rect(CharacterInfo, "character-exp-tick").center();
                    host.frame([
                        egui::Event::PointerMoved(pos),
                        button(pos, true),
                        button(pos, false),
                    ]);
                    host.expect_click(Some((CharacterInfo, "character-exp-toggle")));
                }
            }
        }
    }
}

fn check_scroll(host: &mut Host) {
    use Kind::Skills;
    const VIEWPORT: &str = "skills-scroll";
    host.port.skills.visible = true;
    host.frame([]);
    let icon = host.rect(Skills, CLIPPED_SKILL);
    host.height -= (host.rect(Skills, VIEWPORT).bottom() - icon.center().y).round();
    let output = host.frame([]);
    let (quad, clip) = atlas_quad(&output, CLIPPED_CELL);
    near(
        clip.bottom(),
        host.rect(Skills, VIEWPORT).bottom(),
        "Skills scissor at icon",
    );
    assert!(
        quad.top() < clip.bottom() && clip.bottom() < quad.bottom(),
        "expected a clipped skill: {quad:?} {clip:?}"
    );
    let hidden = egui::pos2(quad.center().x, clip.bottom() + 2.0);
    host.frame([egui::Event::PointerMoved(hidden)]);
    assert_ne!(host.port.skills.hovered(), Some(CLIPPED_SKILL));

    let visible = egui::pos2(quad.center().x, (clip.bottom() + quad.top()) * 0.5);
    let title = host.rect(Skills, "skills-titlebar");
    let use_button = host.rect(Skills, "skills-use");
    host.frame([
        egui::Event::PointerMoved(visible),
        egui::Event::Scroll(egui::vec2(0.0, -40.0)),
    ]);
    host.expect_hover(Some((Skills, CLIPPED_SKILL)));
    let deadline = Instant::now() + Duration::from_secs(2);
    while host.rect(Skills, CLIPPED_SKILL).top() >= quad.top() - 8.0 {
        assert!(Instant::now() < deadline, "skill grid did not scroll");
        std::thread::sleep(Duration::from_millis(5));
        host.frame([]);
    }
    assert_eq!(host.rect(Skills, "skills-titlebar"), title);
    assert_eq!(host.rect(Skills, "skills-use"), use_button);
    host.expect_click(None);
    host.port
        .skills
        .set_class("skills-page-0", "progression-hidden", true);
    host.port
        .skills
        .set_class("skills-page-1", "progression-hidden", false);
    host.frame([]);
    assert!(host.port.skills.rect(CLIPPED_SKILL).is_none());
    host.port
        .skills
        .set_class("skills-page-0", "progression-hidden", false);
    host.port
        .skills
        .set_class("skills-page-1", "progression-hidden", true);
    host.frame([]);
    assert!(
        host.rect(Skills, CLIPPED_SKILL).top() < quad.top() - 8.0,
        "lost the Basic page's scroll position"
    );
    host.port.skills.visible = false;
}

fn check_stacking_and_drag(host: &mut Host) {
    use Kind::{CharacterInfo, SkillTree, Skills};
    host.height = REGULAR;
    host.port.character_info.visible = true;
    host.frame([]);
    host.port.skills.visible = true;
    host.frame([]);
    let overlap = host
        .rect(CharacterInfo, "character-window")
        .intersect(host.rect(Skills, "skills-window"));
    assert!(overlap.is_positive());
    host.frame([egui::Event::PointerMoved(overlap.center())]);
    assert!(host.port.skills.hovered().is_some());
    assert!(host.port.character_info.hovered().is_none());
    host.click(CharacterInfo, "character-titlebar");
    host.expect_click(None);
    host.frame([egui::Event::PointerMoved(overlap.center())]);
    assert!(host.port.character_info.hovered().is_some());
    assert!(host.port.skills.hovered().is_none());

    let title = host.rect(CharacterInfo, "character-titlebar");
    let from = title.center();
    let delta = egui::vec2(61.0, -37.0);
    host.frame([egui::Event::PointerMoved(from), button(from, true)]);
    host.frame([egui::Event::PointerMoved(from + delta)]);
    host.frame([button(from + delta, false)]);
    host.expect_click(None);
    let moved = host.rect(CharacterInfo, "character-titlebar");
    near(moved.left(), title.left() + delta.x, "dragged character x");
    near(moved.top(), title.top() + delta.y, "dragged character y");

    host.port.skill_tree.visible = true;
    host.frame([]);
    let learn = host.rect(SkillTree, LEARN).center();
    host.frame([button(learn, true)]);
    host.windows.settings_open = true;
    host.frame([]);
    host.expect_hover(None);
    host.expect_click(None);
    host.windows.settings_open = false;
    host.frame([button(learn, false)]);
    host.expect_click(None);
}
