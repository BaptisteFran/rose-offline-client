use super::*;

#[test]
fn rml_message_box_draws_above_native_windows_and_owns_input() {
    let _guard = HOST_LOCK.lock().unwrap_or_else(|err| err.into_inner());
    use Kind::MessageBox;

    for (theme, dpi, width, height) in [
        (UiTheme::Modern, 1.0, WIDTH, REGULAR),
        (UiTheme::Classic, 2.0, 420.0, SHORT),
    ] {
        let mut host = Host::new(GAME_DOCUMENTS);
        host.port.theme = theme;
        host.dpi = dpi;
        host.width = width;
        host.height = height;
        let screen = host.screen();
        let native_window = screen.shrink(4.0);
        host.native_cover = Some(native_window);
        let ctx = host.ctx.clone();
        let native_color = egui::Color32::from_rgb(77, 52, 33);
        host.frame([]);
        assert!(host.runtime.visible_document(MessageBox).is_none());
        let output = host.frame_with_ui([], |port, _, _| {
            ctx.layer_painter(egui::LayerId::new(
                egui::Order::Middle,
                egui::Id::new("smoke-native-cover"),
            ))
            .rect_filled(native_window, 0.0, native_color);
            port.message_box_id = Some(egui::Id::new("skill-confirmation"));
            port.message_box.visible = true;
            port.message_box
                .set_text("message-box-message", "Learn Phantom Sword for 20 SP?");
        });
        let window = host.rect(MessageBox, "message-box-window");
        assert!(screen.contains_rect(window));
        near(window.center().x, screen.center().x, "message box center x");
        near(window.center().y, screen.center().y, "message box center y");
        assert!(has_glyphs(
            &host,
            &output,
            host.rect(MessageBox, "message-box-message")
        ));
        let native = output
            .shapes
            .iter()
            .position(
                |shape| matches!(&shape.1, egui::Shape::Rect(rect) if rect.fill == native_color),
            )
            .unwrap();
        let scrim = output.shapes.iter().position(|shape| matches!(&shape.1, egui::Shape::Mesh(mesh) if !mesh.vertices.is_empty() && mesh.vertices.iter().all(|v| v.color == egui::Color32::from_black_alpha(144)))).unwrap();
        assert!(native < scrim, "the modal must dim native windows too");

        let outside = screen.min + egui::vec2(16.0, 16.0);
        host.frame([
            egui::Event::PointerMoved(outside),
            button(outside, true),
            button(outside, false),
        ]);
        assert!(host.port.native_pointer_blocked());
        assert!(host.port.pointer_over_ui());
        host.expect_hover(Some((MessageBox, "message-box-backdrop")));
        host.expect_click(None);
        host.click(MessageBox, "message-box-ok");
        host.expect_click(Some((MessageBox, "message-box-ok")));

        let ok = host.rect(MessageBox, "message-box-ok").center();
        host.frame([egui::Event::PointerMoved(ok), button(ok, true)]);
        host.port.message_box_id = Some(egui::Id::new("next-confirmation"));
        host.frame([button(ok, false)]);
        host.expect_click(None);
        host.click(MessageBox, "message-box-cancel");
        host.expect_click(Some((MessageBox, "message-box-cancel")));
    }
}
