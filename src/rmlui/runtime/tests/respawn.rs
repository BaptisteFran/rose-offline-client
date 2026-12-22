use super::*;

#[test]
fn respawn_centers_both_themes_and_only_owns_pointer_inside() {
    use Kind::Respawn;
    const WINDOW: &str = "respawn-window";
    const MESSAGE: &str = "respawn-message";
    const STATUS: &str = "respawn-status";
    const ACTIONS: [&str; 2] = ["respawn-save-town", "respawn-current-field"];

    let _guard = HOST_LOCK.lock().unwrap_or_else(|err| err.into_inner());
    assert!(!RmlUiPort::default().respawn.visible);
    for (theme, width, dpi, min_action_height) in [
        (UiTheme::Modern, WIDTH, 1.0, 44.0),
        (UiTheme::Modern, 148.0, 2.0, 44.0),
        (UiTheme::Classic, WIDTH, 1.0, 22.0),
        (UiTheme::Classic, 148.0, 2.0, 22.0),
    ] {
        let mut host = Host::new(&[Respawn]);
        host.port.theme = theme;
        host.width = width;
        host.height = SHORT;
        host.dpi = dpi;
        host.port.respawn.visible = false;
        host.frame([]);
        assert!(host.runtime.visible_document(Respawn).is_none());

        host.port.respawn.visible = true;
        let output = host.frame([]);
        let screen = host.screen();
        let window = host.rect(Respawn, WINDOW);
        let message = host.rect(Respawn, MESSAGE);
        assert!(screen.contains_rect(window));
        assert!(window.contains_rect(message));
        near(window.center().x, screen.center().x, "respawn center x");
        near(window.center().y, screen.center().y, "respawn center y");
        near(
            message.center().x,
            window.center().x,
            "death message center x",
        );
        assert!(has_glyphs(&host, &output, message));
        assert!(host.port.respawn.rect(STATUS).is_none());

        let [left, right] = ACTIONS.map(|id| host.rect(Respawn, id));
        assert!(message.bottom() < left.top() && left.right() < right.left());
        near(left.width(), right.width(), "equal action widths");
        near(left.height(), right.height(), "equal action heights");
        near(left.center().y, right.center().y, "same action row");
        for (id, rect) in ACTIONS.into_iter().zip([left, right]) {
            assert!(window.contains_rect(rect));
            assert!(has_glyphs(&host, &output, rect), "missing label for {id}");
            if width == WIDTH {
                near(rect.height(), min_action_height, id);
            } else {
                assert!(rect.height() >= min_action_height - 1.0, "{id} shrank");
            }
            let pos = rect.center();
            host.frame([
                egui::Event::PointerMoved(pos),
                button(pos, true),
                button(pos, false),
            ]);
            assert!(host.port.pointer_over_ui());
            host.expect_hover(Some((Respawn, WINDOW)));
            host.expect_click(None);
        }

        host.port
            .respawn
            .set_text(STATUS, "Waiting to join the zone…");
        host.port.respawn.set_class(STATUS, "respawn-hidden", false);
        let output = host.frame([]);
        assert!(has_glyphs(&host, &output, host.rect(Respawn, STATUS)));
        near(
            host.rect(Respawn, WINDOW).center().y,
            screen.center().y,
            "respawn center with status",
        );

        host.port.respawn.set_class(STATUS, "respawn-hidden", true);
        host.port
            .respawn
            .set_class(WINDOW, "respawn-unavailable", false);
        host.frame([]);
        for id in ACTIONS {
            host.click(Respawn, id);
            host.expect_click(Some((Respawn, id)));
        }

        let outside = egui::pos2(window.left() - 2.0, window.center().y);
        assert!(screen.contains(outside));
        host.frame([
            egui::Event::PointerMoved(outside),
            button(outside, true),
            button(outside, false),
        ]);
        assert!(!host.port.pointer_over_ui());
        host.expect_hover(None);
        host.expect_click(None);

        host.port.respawn.visible = false;
        host.frame([]);
        assert!(host.runtime.visible_document(Respawn).is_none());
    }
}
