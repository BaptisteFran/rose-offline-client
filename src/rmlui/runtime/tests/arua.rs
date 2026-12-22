use super::*;

#[test]
fn arua_tutorial_documents_fit_and_route_clicks() {
    let _guard = HOST_LOCK.lock().unwrap_or_else(|err| err.into_inner());
    use Kind::{AruaCatalog as Catalog, AruaGuide as Guide};

    for (theme, dpi, width, height) in [
        (UiTheme::Modern, 1.0, WIDTH, REGULAR),
        (UiTheme::Modern, 2.0, 640.0, SHORT),
        (UiTheme::Classic, 2.0, 640.0, SHORT),
    ] {
        let mut host = Host::new(GAME_DOCUMENTS);
        host.port.theme = theme;
        host.dpi = dpi;
        host.width = width;
        host.height = height;
        let guide = &mut host.port.arua_guide;
        guide.visible = true;
        guide.set_class("arua-offer", "arua-hidden", false);
        guide.set_text("arua-offer-title", "Plan your skills in the Skill Tree");
        let output = host.frame([]);
        let offer = host.rect(Guide, "arua-offer");
        assert!(host.screen().contains_rect(offer));
        assert!(host.port.arua_guide.rect("arua-step-window").is_none());
        assert!(has_glyphs(
            &host,
            &output,
            host.rect(Guide, "arua-offer-title")
        ));
        for id in ["arua-offer-start", "arua-offer-dismiss"] {
            host.click(Guide, id);
            host.expect_click(Some((Guide, id)));
        }
        host.click(Kind::Menu, "hud-menu-toggle");
        host.expect_click(Some((Kind::Menu, "hud-menu-toggle")));

        let guide = &mut host.port.arua_guide;
        guide.set_class("arua-offer", "arua-hidden", true);
        guide.set_class("arua-step-window", "arua-hidden", false);
        guide.set_text("arua-step-title", "Spend stat points and manage EXP");
        guide.set_text("arua-step-number", "1 / 3");
        guide.set_text(
            "arua-step-text",
            "Open Character (C) and look for the stat points beside your basic stats.",
        );
        guide.set_class("arua-step-status", "arua-hidden", false);
        guide.set_text("arua-step-status", "Try this in game");
        guide.set_class("arua-step-open", "arua-hidden", false);
        guide.set_text("arua-step-open-label", "Open Character");
        guide.set_text("arua-step-next-label", "Skip step");
        let output = host.frame([]);
        let step = host.rect(Guide, "arua-step-window");
        assert!(host.screen().contains_rect(step));
        assert!(host.port.arua_guide.rect("arua-offer").is_none());
        for id in ["arua-step-text", "arua-step-status", "arua-step-number"] {
            assert!(
                has_glyphs(&host, &output, host.rect(Guide, id)),
                "{id} did not render"
            );
        }
        let body = host.rect(Guide, "arua-step-scroll");
        for id in [
            "arua-step-open",
            "arua-step-next",
            "arua-step-pause",
            "arua-step-all",
        ] {
            let button = host.rect(Guide, id);
            assert!(
                body.contains(button.center()),
                "{id} is outside the step viewport"
            );
            assert!(
                has_glyphs(&host, &output, button),
                "{id} label did not render"
            );
            host.click(Guide, id);
            host.expect_click(Some((Guide, id)));
        }
        let title = host.rect(Guide, "arua-step-titlebar").center();
        host.frame([egui::Event::PointerMoved(title), button(title, true)]);
        let moved = title - egui::vec2(60.0, 25.0);
        host.frame([egui::Event::PointerMoved(moved)]);
        host.frame([button(moved, false)]);
        near(
            host.rect(Guide, "arua-step-window").left(),
            step.left() - 60.0,
            "dragged tutorial",
        );
        host.expect_click(None);

        host.port.arua_guide.visible = false;
        let catalog = &mut host.port.arua_catalog;
        catalog.visible = true;
        catalog.set_text("arua-catalog-suggestions-mark", "✓");
        catalog.set_markup(
            "arua-catalog-list",
            concat!(
                "<div class=\"arua-category\">Basics</div>",
                "<button id=\"arua-catalog-lesson-0\" class=\"progression-button arua-lesson\">",
                "<span class=\"arua-lesson-title\">First steps</span>",
                "<span class=\"arua-lesson-badge\">Resume</span></button>"
            ),
        );
        let output = host.frame([]);
        let window = host.rect(Catalog, "arua-catalog-window");
        assert!(host.screen().contains_rect(window));
        assert!(window.contains_rect(host.rect(Catalog, "arua-catalog-search")));
        let pos = {
            let runtime = &mut host.runtime;
            let catalog = runtime.visible_document(Catalog).unwrap();
            let view = runtime.last_view.unwrap();
            let lesson = runtime
                .logical_box(view, catalog, "arua-catalog-lesson-0")
                .unwrap()
                .unwrap();
            assert!(lesson.width() > 0.0 && lesson.height() > 0.0);
            assert!(has_glyphs(&host, &output, lesson));
            lesson.center()
        };
        host.frame([
            egui::Event::PointerMoved(pos),
            button(pos, true),
            button(pos, false),
        ]);
        host.expect_click(Some((Catalog, "arua-catalog-lesson-0")));
        for id in ["arua-catalog-suggestions", "arua-catalog-close"] {
            host.click(Catalog, id);
            host.expect_click(Some((Catalog, id)));
        }
    }
}
