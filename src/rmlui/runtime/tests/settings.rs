use super::*;
use crate::{
    render::RenderScaleLevel,
    ui::{draw_rml_options, UiStateSettings},
    GraphicsModeConfig,
};

struct OptionsHost {
    host: Host,
    state: UiStateSettings,
    config: Config,
}

impl OptionsHost {
    fn new(kinds: &'static [Kind], dpi: f32, height: f32) -> Self {
        let mut host = Host::new(kinds);
        host.dpi = dpi;
        host.height = height;
        host.windows.settings_open = true;
        Self {
            host,
            state: UiStateSettings::default(),
            config: Config::default(),
        }
    }

    fn frame<const N: usize>(&mut self, events: [egui::Event; N]) -> egui::FullOutput {
        let ctx = self.host.ctx.clone();
        let state = &mut self.state;
        let config = &mut self.config;
        self.host.frame_with_ui(events, |port, windows, _| {
            draw_rml_options(
                &ctx,
                &mut port.settings,
                state,
                windows,
                config,
                Some("<Player & Co>"),
                None,
            );
            port.theme = config.interface.ui_theme;
        })
    }

    fn rect(&mut self, id: &str) -> egui::Rect {
        let runtime = &mut self.host.runtime;
        let doc = runtime.visible_document(Kind::Settings).unwrap();
        runtime
            .logical_box(runtime.last_view.unwrap(), doc, id)
            .unwrap()
            .unwrap_or_else(|| panic!("missing {id} at {}x", self.host.dpi))
    }

    fn click_at(&mut self, pos: egui::Pos2) {
        self.frame([
            egui::Event::PointerMoved(pos),
            button(pos, true),
            button(pos, false),
        ]);
        self.frame([]);
    }

    fn click(&mut self, id: &str) {
        let pos = self.rect(id).center();
        self.click_at(pos);
    }

    fn select(&mut self, id: &str, choice: usize) {
        let viewport = self.rect("options-scroll");
        let center = self.rect(id).center();
        if !viewport.contains(center) {
            let runtime = &mut self.host.runtime;
            let doc = runtime.visible_document(Kind::Settings).unwrap();
            runtime
                .context
                .scroll_to_bottom(doc, "options-scroll")
                .unwrap();
            runtime.context.render().unwrap();
            self.frame([]);
        }
        let center = self.rect(id).center();
        assert!(
            viewport.contains(center),
            "{id} at {center:?} is outside {viewport:?}"
        );
        let x = center.x;
        let runtime = &mut self.host.runtime;
        let view = runtime.last_view.unwrap();
        let before = runtime.hit(view, center).unwrap();
        assert_eq!(before, Some((Kind::Settings, id.into())));
        self.click_at(center);
        let expected = format!("{id}-choice-{choice}");
        let screen = self.host.screen();
        let runtime = &mut self.host.runtime;
        let view = runtime.last_view.unwrap();
        let doc = runtime.visible_document(Kind::Settings).unwrap();
        // The native select's popup can open above or below the control, and
        // its options live outside the document's ordinary ID lookup tree.
        let mut hits = HashSet::new();
        let at = (1..self.host.height as u32)
            .map(|y| egui::pos2(x, screen.top() + y as f32))
            .find(|&pos| {
                let hit = runtime.context.hit_test(view.pixel(pos)).unwrap();
                if let Some(id) = hit.as_ref().and_then(|hit| hit.element_id.as_ref()) {
                    hits.insert(id.clone());
                }
                hit.is_some_and(|hit| {
                    hit.document == doc && hit.element_id.as_deref() == Some(expected.as_str())
                })
            })
            .unwrap_or_else(|| {
                panic!("missing native select choice {expected}; hit IDs: {hits:?}")
            });
        self.click_at(at);
    }
}

#[test]
fn options_use_native_form_inputs_and_preserve_window_size() {
    let _guard = HOST_LOCK.lock().unwrap_or_else(|err| err.into_inner());
    for dpi in [1.0, 2.0] {
        let mut options = OptionsHost::new(GAME_DOCUMENTS, dpi, REGULAR);
        options.config.graphics.resolutions = vec![(1280, 720), (1440, 900), (1920, 1080)];
        options.frame([]);
        options.click("options-quickbar2");
        assert!(!options.config.interface.quickbar2_enabled);
        options.select("options-theme", 0);
        assert_eq!(options.config.interface.ui_theme, UiTheme::Classic);

        options.click("options-tab-graphics");
        options.select("options-quality", 3);
        assert_eq!(
            options.config.graphics.options.render_scale_level,
            RenderScaleLevel::High
        );
        options.select("options-resolution", 1);
        let selected = GraphicsModeConfig::Window {
            width: 1440.0,
            height: 900.0,
        };
        assert!(options.config.graphics.mode == selected);
        options.select("options-screen", 1);
        assert!(options.config.graphics.mode == GraphicsModeConfig::Fullscreen);
        options.select("options-screen", 0);
        assert!(options.config.graphics.mode == selected);

        options.click("options-lightning");
        assert!(!options.config.graphics.weather_lightning_enabled);
        options.click("options-weather");
        options.click("options-lightning");
        assert!(options.config.graphics.immersive_weather_enabled);
        assert!(options.config.graphics.weather_lightning_enabled);

        options.click("options-tab-sound");
        let master = options.rect("options-volume-master");
        options.click_at(egui::pos2(
            master.left() + master.width() * 0.8,
            master.center().y,
        ));
        assert!(options.config.sound.volume.global > 0.7);
        options.click("options-sound-enabled");
        assert!(!options.config.sound.enabled);

        options.click("options-tab-account");
        let html = options
            .host
            .markup(Kind::Settings, "options-detail-account");
        assert!(html.contains("&lt;Player &amp; Co&gt;"), "{html}");
        options.click("options-tab-about");
        assert_eq!(
            options
                .host
                .markup(Kind::Settings, "options-detail-version"),
            env!("CARGO_PKG_VERSION")
        );
        options.click("options-close");
        assert!(!options.host.windows.settings_open);
        assert!(options
            .host
            .runtime
            .visible_document(Kind::Settings)
            .is_none());
    }
}

#[test]
fn options_checkboxes_render_their_state_without_font_glyphs() {
    let _guard = HOST_LOCK.lock().unwrap_or_else(|err| err.into_inner());
    for dpi in [1.0, 2.0] {
        let mut options = OptionsHost::new(&[Kind::Settings], dpi, REGULAR);
        options.frame([]);
        options.click("options-tab-graphics");
        for (theme, color) in [
            (UiTheme::Modern, egui::Color32::from_rgb(0xe8, 0xd4, 0x9d)),
            (UiTheme::Classic, egui::Color32::WHITE),
        ] {
            options.config.interface.ui_theme = theme;
            options.config.graphics.options.bloom_enabled = false;
            let indicator = options.rect("options-bloom-box");
            let label = egui::pos2(indicator.right() + 30.0, indicator.center().y);
            for (click, checked) in [
                (None, false),
                (Some(indicator.center()), true),
                (Some(label), false),
            ] {
                if let Some(pos) = click {
                    options.click_at(pos);
                }
                let output = options.frame([]);
                assert_eq!(options.config.graphics.options.bloom_enabled, checked);
                let interior = options.rect("options-bloom-box").shrink(2.0);
                let state = format!("{theme:?} at {dpi}×, checked={checked}");
                assert!(
                    !has_glyphs(&options.host, &output, interior),
                    "checkbox indicator contains text: {state}"
                );
                assert_eq!(
                    has_untextured_color(&output, interior, color),
                    checked,
                    "incorrect checkmark rendering: {state}"
                );
            }
        }
    }
}

#[test]
fn options_fit_and_scroll_on_short_screens_without_clicking_the_hud() {
    let _guard = HOST_LOCK.lock().unwrap_or_else(|err| err.into_inner());
    let mut options = OptionsHost::new(GAME_DOCUMENTS, 2.0, SHORT);
    options.host.width = 640.0;
    let screen = options.host.screen();
    let output = options.frame([]);
    let window = options.rect("options-window");
    assert!(screen.contains(window.min) && screen.contains(window.max));
    assert!(has_glyphs(
        &options.host,
        &output,
        options.host.rect(Kind::Settings, "options-tab-gameplay")
    ));
    let viewport = options.rect("options-scroll");
    let original_top = options.rect("options-theme").top();
    assert!(original_top >= viewport.bottom());
    options.frame([
        egui::Event::PointerMoved(viewport.center()),
        egui::Event::Scroll(egui::vec2(0.0, -800.0)),
    ]);
    // Native smooth scroll settles over subsequent updates.
    let until = Instant::now() + Duration::from_secs(1);
    while options.rect("options-theme").bottom() > viewport.bottom() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(12));
        options.frame([]);
    }
    assert!(options.rect("options-theme").bottom() <= viewport.bottom());
    let backdrop = screen.left_top() + egui::vec2(1.0, 1.0);
    options.click_at(backdrop);
    assert!(options.host.port.pointer_over_ui());
    assert!(options.host.port.hud.take_clicks().is_empty());
    assert!(options.host.windows.settings_open);
}
