use super::*;

fn populated_panel(kind: Kind, panel: &mut Panel, title: &str) -> &'static str {
    panel.visible = true;
    let show = |panel: &mut Panel, id| panel.set_class(id, "progression-hidden", false);
    match kind {
        Kind::Quests => {
            panel.set_text("quests-count", "1 active quest");
            panel.set_markup("quests-rows", "<button id=\"quests-select-0-123\" class=\"progression-button\"><span>Lost Puppy</span></button>");
            show(panel, "quests-detail");
            show(panel, "quests-footer");
            panel.set_text("quests-name", "Lost Puppy");
            panel.set_text(
                "quests-description",
                "Ask the villagers about the missing puppy.",
            );
            "quests-select-0-123"
        }
        Kind::Pets => {
            panel.set_class("pets-status", "progression-hidden", true);
            show(panel, "pets-details");
            show(panel, "pets-roster");
            panel.set_markup("pets-roster", "<button id=\"pets-select-0\" class=\"progression-button progression-tab active\"><span>Ronya</span></button>");
            panel.set_text("pets-name", "Ronya");
            panel.set_text("pets-species", "Puppy");
            panel.set_text("pets-state", "With owner");
            panel.set_text("pets-affinity", "3 / 5");
            "pets-select-0"
        }
        Kind::EventCalendar => {
            panel.set_text("event-calendar-title", title);
            panel.set_text("event-calendar-close-label", "×");
            panel.set_text("event-calendar-prev-label", "‹");
            panel.set_text("event-calendar-next-label", "›");
            panel.set_text("event-calendar-month", "December 2026");
            panel.set_class("event-calendar-empty", "progression-hidden", true);
            show(panel, "event-calendar-content");
            panel.set_markup("event-calendar-days", "<div class=\"calendar-week\"><button id=\"event-calendar-day-20791\" class=\"progression-button calendar-day\"><span>4</span></button></div>");
            panel.set_text("event-calendar-status", "Server time 18:00");
            "event-calendar-day-20791"
        }
        Kind::Roulette => {
            panel.set_text("roulette-title", title);
            panel.set_text("roulette-close-label", "×");
            panel.set_text("roulette-marquee", "Daily Roulette");
            panel.set_text("roulette-spin-label", "Spin");
            panel.set_text("roulette-refresh-label", "Refresh");
            for i in 0..4 {
                panel.set_markup(format!("roulette-strip-{i}"), ROULETTE_TILES);
            }
            "roulette-refresh"
        }
        Kind::DungeonFinder => {
            panel.set_markup("dungeon-finder-list-dungeons", "<button id=\"dungeon-finder-select-7\" class=\"progression-button dungeon-finder-tile\"><span>Forgotten Temple</span></button>");
            show(panel, "dungeon-finder-details");
            show(panel, "dungeon-finder-roles");
            show(panel, "dungeon-finder-actions");
            panel.set_text("dungeon-finder-name", "Forgotten Temple");
            panel.set_text("dungeon-finder-level", "50–80");
            "dungeon-finder-select-7"
        }
        _ => unreachable!(),
    }
}

#[test]
fn gameplay_windows_fit_both_themes_and_route_clicks_over_the_map() {
    let _guard = HOST_LOCK.lock().unwrap_or_else(|err| err.into_inner());
    use Kind::{DungeonFinder, EventCalendar, Pets, Quests, Roulette};

    for (theme, dpi, width, height) in [
        (UiTheme::Modern, 1.0, WIDTH, REGULAR),
        (UiTheme::Modern, 2.0, 420.0, SHORT),
        (UiTheme::Classic, 2.0, 420.0, SHORT),
    ] {
        let mut host = Host::new(GAME_DOCUMENTS);
        host.port.theme = theme;
        host.dpi = dpi;
        host.width = width;
        host.height = height;
        host.windows.minimap_expanded = true;
        host.port.minimap.visible = true;
        host.port
            .minimap
            .set_class("rose-minimap", "minimap-expanded", true);
        host.frame([]);

        for (kind, prefix, title) in [
            (Quests, "quests", "Quests"),
            (Pets, "pets", "Pets"),
            (EventCalendar, "event-calendar", "Event Calendar"),
            (Roulette, "roulette", "Daily Roulette"),
            (DungeonFinder, "dungeon-finder", "Dungeon Finder"),
        ] {
            let action = populated_panel(kind, kind.panel(&mut host.port), title);
            let output = host.frame([]);
            let window = host.rect(kind, &format!("{prefix}-window"));
            assert!(
                host.screen().contains_rect(window),
                "{title} must fit in the viewport"
            );
            let titlebar = host.rect(kind, &format!("{prefix}-titlebar"));
            assert!(
                has_glyphs(&host, &output, titlebar),
                "{title} title did not render"
            );
            let action_rect = {
                let runtime = &mut host.runtime;
                let doc = runtime.visible_document(kind).unwrap();
                runtime
                    .logical_box(runtime.last_view.unwrap(), doc, action)
                    .unwrap()
                    .unwrap()
            };
            assert!(
                window.contains(action_rect.center()),
                "{action} is outside the window"
            );
            assert!(
                has_glyphs(&host, &output, action_rect),
                "{action} label did not render"
            );
            let pos = action_rect.center();
            host.frame([
                egui::Event::PointerMoved(pos),
                button(pos, true),
                button(pos, false),
            ]);
            host.expect_hover(Some((kind, action)));
            host.expect_click(Some((kind, action)));
            let close = format!("{prefix}-close");
            host.click(kind, &close);
            host.expect_click(Some((kind, &close)));
            kind.panel(&mut host.port).visible = false;
            host.frame([]);
            assert!(host.runtime.visible_document(kind).is_none());
        }

        populated_panel(Quests, &mut host.port.quest_list, "Quests");
        populated_panel(Pets, &mut host.port.pets, "Pets");
        host.frame([]);
        let overlap = host.screen().center();
        let view = host.runtime.last_view.unwrap();
        assert_eq!(host.runtime.hit(view, overlap).unwrap().unwrap().0, Pets);
        host.port.quest_list.raise_requested = true;
        host.frame([]);
        assert_eq!(host.runtime.hit(view, overlap).unwrap().unwrap().0, Quests);
    }
}

const ROULETTE_TILES: &str = r#"
    <div class="roulette-tile"><div class="roulette-symbol roulette-art-zuly"/><div class="roulette-reel-name">Zuly</div></div>
    <div class="roulette-tile"><div class="roulette-symbol roulette-art-mall"/><div class="roulette-reel-name">Item Mall Points</div></div>"#;

#[test]
fn roulette_atlas_moves_behind_the_reel_viewport() {
    let _guard = HOST_LOCK.lock().unwrap_or_else(|err| err.into_inner());
    let mut host = Host::new(&[Kind::Roulette]);
    host.dpi = 2.0;
    host.width = 332.0;
    host.height = SHORT;
    let panel = &mut host.port.roulette;
    panel.visible = true;
    panel.set_markup("roulette-strip-0", ROULETTE_TILES);
    let initial = host.frame([]);
    let texture = host.runtime.atlases.by_name[ROULETTE_ATLAS];
    let doc = host.runtime.visible_document(Kind::Roulette).unwrap();
    let view = host.runtime.last_view.unwrap();
    let reel = host
        .runtime
        .logical_box(view, doc, "roulette-reel-0")
        .unwrap()
        .unwrap();
    let coin = |output: &egui::FullOutput| {
        output
            .shapes
            .iter()
            .find_map(|egui::epaint::ClippedShape(clip, shape)| {
                let egui::Shape::Mesh(mesh) = shape else {
                    return None;
                };
                (mesh.texture_id == texture && mesh.vertices.iter().all(|v| v.uv.x <= 1.0 / 3.0))
                    .then(|| (mesh.calc_bounds(), *clip))
            })
            .expect("Zuly sprite must use the embedded atlas")
    };
    let (start, clip) = coin(&initial);
    assert!(reel.contains_rect(clip));
    assert!(clip.contains_rect(start));

    host.port
        .roulette
        .set_property("roulette-strip-0", "transform", "translateY(-50%)");
    let moving = host.frame([]);
    let (shifted, shifted_clip) = coin(&moving);
    assert_eq!(shifted_clip, clip);
    near(
        start.min.y - shifted.min.y,
        clip.height() / 2.0,
        "half of a reel tile",
    );
    assert!(shifted.min.y < clip.min.y && shifted.max.y > clip.min.y);
}

#[test]
fn dungeon_leaderboard_keeps_controls_visible_while_its_rows_scroll() {
    let _guard = HOST_LOCK.lock().unwrap_or_else(|err| err.into_inner());
    use Kind::{DungeonFinder as Finder, DungeonLeaderboard as Board};

    const TITLE: &str = "dungeon-leaderboard-titlebar";
    const CLOSE: &str = "dungeon-leaderboard-close";
    const REFRESH: &str = "dungeon-leaderboard-refresh";
    let group = format!(
        "{}, Clarisse &amp; Jorek, Vera",
        "LongCharacterName".repeat(6)
    );
    let rows: String = (1..=12)
        .map(|rank| {
            format!(
                r#"<div id="dungeon-leaderboard-test-row-{rank}" class="leaderboard-row">
                    <div class="leaderboard-rank">#{rank}</div>
                    <div class="leaderboard-time"><span class="leaderboard-label">Time:</span> 1:01:01</div>
                    <div class="leaderboard-deaths"><span class="leaderboard-label">Deaths:</span> 2</div>
                    <div class="leaderboard-size"><span class="leaderboard-label">Size:</span> 4</div>
                    <div id="dungeon-leaderboard-test-group-{rank}" class="leaderboard-group"><span class="leaderboard-label">Group:</span> {group}</div>
                    <div class="leaderboard-date"><span class="leaderboard-label">Date (UTC):</span> 2024-01-01</div>
                </div>"#
            )
        })
        .collect();
    let row_box = |host: &mut Host, id| {
        let doc = host.runtime.visible_document(Board).unwrap();
        let view = host.runtime.last_view.unwrap();
        host.runtime.logical_box(view, doc, id).unwrap().unwrap()
    };

    for (theme, dpi, width, height) in [
        (UiTheme::Modern, 1.0, WIDTH, REGULAR),
        (UiTheme::Modern, 2.0, 332.0, 260.0),
        (UiTheme::Classic, 2.0, 332.0, 260.0),
    ] {
        let mut host = Host::new(&[Finder, Board]);
        host.port.theme = theme;
        host.dpi = dpi;
        host.width = width;
        host.height = height;
        host.port.dungeon_finder.visible = true;
        let panel = &mut host.port.dungeon_leaderboard;
        panel.visible = true;
        panel.set_text("dungeon-leaderboard-name", "Forgotten <Temple> & Co.");
        panel.set_class("dungeon-leaderboard-header", "progression-hidden", false);
        panel.set_markup("dungeon-leaderboard-results", &rows);
        let output = host.frame([]);

        let window = host.rect(Board, "dungeon-leaderboard-window");
        let content = host.rect(Board, "dungeon-leaderboard-content");
        let title = host.rect(Board, TITLE);
        let close = host.rect(Board, CLOSE);
        let refresh = host.rect(Board, REFRESH);
        assert!(host.screen().contains_rect(window));
        assert!(window.contains_rect(content) && content.is_positive());
        for rect in [title, close, refresh] {
            assert!(window.contains_rect(rect));
            assert!(has_glyphs(&host, &output, rect));
        }
        let members = row_box(&mut host, "dungeon-leaderboard-test-group-1");
        assert!(content.contains_rect(members));
        assert!(has_glyphs(&host, &output, members));
        let header = host.panel(Board).rect("dungeon-leaderboard-header");
        if width < 450.0 {
            assert!(header.is_none());
            assert!(members.height() > 16.0, "group must wrap on narrow screens");
        } else {
            assert!(has_glyphs(&host, &output, header.unwrap()));
            let finder = host.rect(Finder, "dungeon-finder-titlebar").center();
            let view = host.runtime.last_view.unwrap();
            assert_eq!(host.runtime.hit(view, finder).unwrap().unwrap().0, Finder);
        }

        let passive = members.center();
        host.frame([
            egui::Event::PointerMoved(passive),
            button(passive, true),
            button(passive, false),
        ]);
        assert!(host.port.pointer_over_ui());
        host.expect_click(None);

        const LAST_ROW: &str = "dungeon-leaderboard-test-row-12";
        assert!(row_box(&mut host, LAST_ROW).top() >= content.bottom());
        host.frame([
            egui::Event::PointerMoved(content.center()),
            egui::Event::Scroll(egui::vec2(0.0, -2400.0)),
        ]);
        let deadline = Instant::now() + Duration::from_secs(2);
        while row_box(&mut host, LAST_ROW).bottom() > content.bottom() + 1.0 {
            assert!(
                Instant::now() < deadline,
                "last ranking row could not be reached"
            );
            std::thread::sleep(Duration::from_millis(12));
            host.frame([]);
        }
        assert_eq!(host.rect(Board, TITLE), title);
        assert_eq!(host.rect(Board, REFRESH), refresh);
        host.click(Board, REFRESH);
        host.expect_click(Some((Board, REFRESH)));
        host.click(Board, CLOSE);
        host.expect_click(Some((Board, CLOSE)));

        if width == WIDTH {
            let from = title.center();
            let delta = egui::vec2(48.0, -32.0);
            host.frame([egui::Event::PointerMoved(from), button(from, true)]);
            host.frame([egui::Event::PointerMoved(from + delta)]);
            host.frame([button(from + delta, false)]);
            let moved = host.rect(Board, TITLE);
            near(
                moved.left(),
                title.left() + delta.x,
                "dragged leaderboard x",
            );
            near(moved.top(), title.top() + delta.y, "dragged leaderboard y");
            host.expect_click(None);
        }
    }
}
