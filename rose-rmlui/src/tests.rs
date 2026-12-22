use super::*;

// RmlUi is process-global. Keep the tests independent under Cargo's parallel harness.
static TEST_RUNTIME: Mutex<()> = Mutex::new(());

fn serial() -> MutexGuard<'static, ()> {
    TEST_RUNTIME.lock().unwrap_or_else(|e| e.into_inner())
}

fn frame(cx: &mut Context) -> Frame {
    cx.update().unwrap();
    let frame = cx.render().unwrap();
    let mut referenced = HashSet::new();
    for batch in &frame.batches {
        for axis in 0..2 {
            assert!(batch.clip.min[axis] < batch.clip.max[axis]);
            assert!(batch.clip.max[axis] <= frame.dimensions[axis]);
        }
        assert!(!batch.indices.is_empty());
        assert_eq!(batch.indices.len() % 3, 0);
        assert!(batch
            .indices
            .iter()
            .all(|i| (*i as usize) < batch.vertices.len()));
        for v in &batch.vertices {
            assert!(v.position.into_iter().chain(v.uv).all(f32::is_finite));
            assert!(v.rgba[..3].iter().all(|c| *c <= v.rgba[3]));
        }
        referenced.extend(batch.texture);
    }
    let present: HashSet<_> = frame.textures.iter().map(|t| t.id).collect();
    assert_eq!(present.len(), frame.textures.len());
    assert_eq!(present, referenced);
    frame
}

fn batch_with_color(frame: &Frame, rgba: [u8; 4]) -> (usize, &DrawBatch) {
    frame
        .batches
        .iter()
        .enumerate()
        .find(|(_, batch)| {
            !batch.vertices.is_empty() && batch.vertices.iter().all(|v| v.rgba == rgba)
        })
        .expect("expected a batch with the given premultiplied color")
}

fn near(actual: [f32; 2], expected: [f32; 2]) {
    for (a, b) in actual.into_iter().zip(expected) {
        assert!(
            (a - b).abs() < 0.02,
            "expected {expected:?}, got {actual:?}"
        );
    }
}

#[test]
fn lifecycle_and_stale_document_ids() {
    let _guard = serial();
    assert!(matches!(
        Context::new([0, 100], 1.0),
        Err(Error::InvalidInput("dimensions"))
    ));
    assert!(matches!(
        Context::new([200, 100], f32::NAN),
        Err(Error::InvalidInput("dp ratio"))
    ));
    let mut cx = Context::new([200, 100], 1.0).unwrap();
    assert!(
        std::thread::spawn(|| matches!(Context::new([1, 1], 1.0), Err(Error::ContextInUse)))
            .join()
            .unwrap()
    );
    assert_eq!(cx.render(), Err(Error::UpdateRequired));
    assert_eq!(
        cx.set_dimensions([u32::MAX, 1]),
        Err(Error::InvalidInput("dimensions"))
    );
    assert_eq!(cx.set_dp_ratio(0.0), Err(Error::InvalidInput("dp ratio")));
    assert_eq!(
        cx.set_dp_ratio(f32::MAX),
        Err(Error::InvalidInput("dp ratio"))
    );

    let rml = r#"<rml><head/><body><div id="hud"/></body></rml>"#;
    let rcss = "#hud { display: block; width: 90px; height: 20px; background-color: #112233; }";
    let id = cx.load_document("ui/hud.rml", rml, rcss).unwrap();
    assert!(frame(&mut cx).batches.is_empty());
    assert_eq!(cx.element_box(id, "hud").unwrap(), None);
    cx.show(id).unwrap();
    cx.update().unwrap();
    assert_eq!(cx.hit_test([5.0, 5.0]), Err(Error::RenderRequired));
    let shown = cx.render().unwrap();
    assert!(!shown.batches.is_empty());
    cx.hide(id).unwrap();
    assert!(frame(&mut cx).batches.is_empty());
    cx.close_document(id).unwrap();
    assert_eq!(cx.show(id), Err(Error::DocumentNotFound));
    assert!(frame(&mut cx).batches.is_empty());
    drop(cx);

    let mut cx = Context::new([200, 100], 1.0).unwrap();
    let new_id = cx.load_document("ui/hud.rml", rml, rcss).unwrap();
    assert_ne!(id, new_id);
    assert_eq!(
        cx.set_text(id, "hud", "stale"),
        Err(Error::DocumentNotFound)
    );
    assert!(!shown.batches.is_empty());
}

#[test]
fn hud_styles_dp_layout_hit_testing_and_literal_text() {
    let _guard = serial();
    let mut cx = Context::new([120, 100], 1.0).unwrap();
    let doc = cx
        .load_document(
            "ui/panel.rml",
            r##"<rml><head><style>#panel { width: 6px; }</style></head>
            <body><div id="panel"><div id="title"/></div><div id="top"/></body></rml>"##,
            "body { width: 100%; height: 100%; pointer-events: none; }
         #panel { position: absolute; left: 12px; top: 10px; width: 30dp; height: 24px;
                  pointer-events: auto; background-color: #203040; }
         #panel.highlight { background-color: #ff8020; }
         #top { position: absolute; left: 20px; top: 12px; width: 15px; height: 10px;
                z-index: 2; pointer-events: auto; background-color: #487800; }",
        )
        .unwrap();
    cx.show(doc).unwrap();
    let initial = frame(&mut cx);
    batch_with_color(&initial, [32, 48, 64, 255]);
    assert_eq!(
        cx.element_box(doc, "panel").unwrap(),
        Some(Rect {
            min: [12.0, 10.0],
            max: [42.0, 34.0]
        })
    );
    assert_eq!(
        cx.hit_test([23.0, 14.0]).unwrap(),
        Some(Hit {
            document: doc,
            element_id: Some("top".into())
        })
    );
    assert_eq!(cx.hit_test([2.0, 2.0]).unwrap(), None);
    assert_eq!(cx.hit_test([120.0, 10.0]).unwrap(), None);

    cx.set_text(doc, "title", r#"É <b id="spoof">X</b>&lt; {{value}}"#)
        .unwrap();
    assert_eq!(
        cx.inner_rml(doc, "title").unwrap(),
        "É &lt;b id=&quot;spoof&quot;&gt;X&lt;/b&gt;&amp;lt; {{value}}"
    );
    assert_eq!(cx.inner_rml(doc, "spoof"), Err(Error::ElementNotFound));
    assert_eq!(
        cx.set_text(doc, "title", "not\0text"),
        Err(Error::InvalidInput("text"))
    );
    cx.set_inner_rml(doc, "title", r#"<span id="trusted"/>"#)
        .unwrap();
    assert_eq!(cx.inner_rml(doc, "trusted").unwrap(), "");
    assert_eq!(cx.inner_rml(doc, "#parent"), Err(Error::ElementNotFound));

    cx.set_class(doc, "panel", "highlight", true).unwrap();
    cx.set_property(doc, "top", "pointer-events", "none")
        .unwrap();
    assert_eq!(
        cx.set_property(doc, "panel", "not-a-real-property", "1"),
        Err(Error::InvalidProperty)
    );
    cx.set_dp_ratio(2.0).unwrap();
    cx.set_dimensions([200, 90]).unwrap();
    let changed = frame(&mut cx);
    assert_eq!(cx.dp_ratio(), 2.0);
    assert_eq!(cx.dimensions(), [200, 90]);
    assert_eq!(changed.dimensions, cx.dimensions());
    batch_with_color(&changed, [255, 128, 32, 255]);
    assert_eq!(
        cx.element_box(doc, "panel").unwrap(),
        Some(Rect {
            min: [12.0, 10.0],
            max: [72.0, 34.0]
        })
    );
    assert_eq!(
        cx.hit_test([23.0, 14.0])
            .unwrap()
            .unwrap()
            .element_id
            .as_deref(),
        Some("panel")
    );

    cx.set_class(doc, "panel", "highlight", false).unwrap();
    cx.set_text(doc, "title", "").unwrap();
    assert_eq!(cx.inner_rml(doc, "title").unwrap(), "");
    batch_with_color(&frame(&mut cx), [32, 48, 64, 255]);
}

#[test]
fn clips_in_viewport_space_and_applies_transform_after_translation() {
    let _guard = serial();
    let mut cx = Context::new([128, 96], 1.0).unwrap();
    let doc = cx.load_document(
        "ui/meshes.rml",
        r#"<rml><head/><body><div id="clip"><div id="spill"/></div><div id="moved"/></body></rml>"#,
        "body { width: 100%; height: 100%; }
         #clip { position: absolute; left: 8px; top: 10px; width: 30px; height: 20px;
                 overflow: hidden; background-color: #203040; }
         #spill { display: block; margin: 2px 0 0 18px; width: 40px; height: 16px;
                  transform: translateX(2px); background-color: #c8643280; }
         #moved { position: absolute; left: 55px; top: 43px; width: 10px; height: 6px;
                  transform-origin: 0px 0px; transform: translate(5px, 3px) rotate(90deg);
                  background-color: #0000ff; }",
    ).unwrap();
    cx.show(doc).unwrap();
    let frame = frame(&mut cx);
    let (parent, _) = batch_with_color(&frame, [32, 48, 64, 255]);
    let (child, spill) = batch_with_color(&frame, [100, 50, 25, 128]);
    assert!(parent < child);
    assert_eq!(
        spill.clip,
        ClipRect {
            min: [8, 10],
            max: [38, 30]
        }
    );
    assert!(spill.vertices.iter().any(|v| v.position[0] > 38.0));
    assert_eq!(spill.texture, None);
    let (_, moved) = batch_with_color(&frame, [0, 0, 255, 255]);
    assert_eq!(
        moved.clip,
        ClipRect {
            min: [0, 0],
            max: [128, 96]
        }
    );
    for expected in [[54.0, 46.0], [60.0, 46.0], [54.0, 56.0], [60.0, 56.0]] {
        assert!(
            moved
                .vertices
                .iter()
                .any(|v| (v.position[0] - expected[0]).abs() < 0.02
                    && (v.position[1] - expected[1]).abs() < 0.02),
            "missing transformed corner {expected:?}: {moved:?}"
        );
    }
    let bounds = cx.element_box(doc, "moved").unwrap().unwrap();
    near(bounds.min, [54.0, 46.0]);
    near(bounds.max, [60.0, 56.0]);
    assert_eq!(
        cx.hit_test([57.0, 53.0])
            .unwrap()
            .unwrap()
            .element_id
            .as_deref(),
        Some("moved")
    );
    assert_eq!(
        cx.hit_test([33.0, 15.0])
            .unwrap()
            .unwrap()
            .element_id
            .as_deref(),
        Some("spill")
    );
    assert_ne!(
        cx.hit_test([45.0, 15.0])
            .unwrap()
            .and_then(|hit| hit.element_id)
            .as_deref(),
        Some("spill")
    );
}

#[test]
fn captures_freetype_atlas_and_host_registered_image() {
    let _guard = serial();
    let mut cx = Context::new([200, 100], 1.0).unwrap();
    let path = env!("ROSE_RMLUI_TEST_FONT");
    cx.load_font_path(path, true).unwrap();
    let bytes = std::fs::read(path).unwrap();
    cx.load_font_memory(&bytes, "HudTest", FontOptions::default())
        .unwrap();
    drop(bytes);
    let image = cx
        .register_external_texture("ui/icons/hp.tga", [16, 8])
        .unwrap();
    assert_eq!(
        cx.register_external_texture("ui/icons/hp.tga", [16, 8]),
        Ok(image)
    );
    assert_eq!(
        cx.register_external_texture("ui/icons/hp.tga", [16, 9]),
        Err(Error::TextureSizeConflict)
    );

    let doc = cx.load_document(
        "ui/hud.rml",
        r#"<rml><head/><body><img id="icon" src="icons/hp.tga"/><div id="label"/></body></rml>"#,
        "body { width: 100%; font-family: HudTest; font-size: 16px; }
         #icon { position: absolute; left: 4px; top: 5px; }
         #label { position: absolute; left: 25px; top: 10px; color: #ffe080; }",
    ).unwrap();
    cx.set_text(doc, "label", "HP 95 & +").unwrap();
    cx.show(doc).unwrap();
    let first = frame(&mut cx);
    assert_eq!(
        cx.element_box(doc, "icon").unwrap(),
        Some(Rect {
            min: [4.0, 5.0],
            max: [20.0, 13.0]
        })
    );
    let icon_batch = first
        .batches
        .iter()
        .find(|b| b.texture == Some(image))
        .unwrap();
    for uv in [[0.0, 0.0], [1.0, 0.0], [0.0, 1.0], [1.0, 1.0]] {
        assert!(icon_batch.vertices.iter().any(|vertex| vertex.uv == uv));
    }
    assert!(first.textures.contains(&Texture {
        id: image,
        size: [16, 8],
        data: TextureData::External {
            source: "ui/icons/hp.tga".into()
        }
    }));
    let (atlas, pixels) = first
        .textures
        .iter()
        .find_map(|t| match &t.data {
            TextureData::Generated { rgba } => Some((t, rgba)),
            TextureData::External { .. } => None,
        })
        .expect("FreeType did not produce a glyph atlas");
    assert_eq!(pixels.len(), (atlas.size[0] * atlas.size[1] * 4) as usize);
    assert!(pixels.chunks_exact(4).any(|p| p[3] != 0));
    assert!(pixels
        .chunks_exact(4)
        .all(|p| p[0..3].iter().all(|c| *c <= p[3])));
    assert!(first.batches.iter().any(|b| b.texture == Some(atlas.id)));
    let second = frame(&mut cx);
    let shared = second.textures.iter().find(|t| t.id == atlas.id).unwrap();
    let TextureData::Generated { rgba } = &shared.data else {
        panic!("expected generated atlas")
    };
    assert!(Arc::ptr_eq(pixels, rgba));
    drop(cx);
    assert!(!pixels.is_empty());
}

#[test]
fn rejects_mask_and_layer_frames_without_poisoning_future_frames() {
    let _guard = serial();
    let mut cx = Context::new([100, 70], 1.0).unwrap();
    let doc = cx
        .load_document(
            "ui/masks.rml",
            r#"<rml><head/><body><div id="clip"><div id="spill"/></div></body></rml>"#,
            "#clip { display: block; width: 32px; height: 24px; overflow: hidden; border-radius: 6px; }
         #spill { display: block; width: 60px; height: 30px; background-color: #223344; }",
        )
        .unwrap();
    cx.show(doc).unwrap();
    cx.update().unwrap();
    assert_eq!(
        cx.render(),
        Err(Error::UnsupportedRenderFeature(RenderFeature::ClipMask))
    );
    cx.set_property(doc, "clip", "border-radius", "0px")
        .unwrap();
    assert!(!frame(&mut cx).batches.is_empty());

    cx.set_property(doc, "spill", "box-shadow", "4px 4px 4px #000000")
        .unwrap();
    cx.update().unwrap();
    for _ in 0..2 {
        assert_eq!(
            cx.render(),
            Err(Error::UnsupportedRenderFeature(RenderFeature::Layers))
        );
    }
    cx.set_property(doc, "spill", "box-shadow", "none").unwrap();
    assert!(!frame(&mut cx).batches.is_empty());
}

#[test]
fn rejects_shader_and_projective_geometry() {
    let _guard = serial();
    let mut cx = Context::new([100, 70], 1.0).unwrap();
    let doc = cx
        .load_document(
            "ui/effects.rml",
            r#"<rml><head/><body><div id="fx"/></body></rml>"#,
            "#fx { display: block; width: 40px; height: 24px; background-color: #223344;
               decorator: linear-gradient(yellow, blue); }",
        )
        .unwrap();
    cx.show(doc).unwrap();
    cx.update().unwrap();
    assert_eq!(
        cx.render(),
        Err(Error::UnsupportedRenderFeature(RenderFeature::Shader))
    );

    cx.set_property(doc, "fx", "decorator", "none").unwrap();
    cx.set_property(doc, "fx", "transform", "perspective(200px) rotateY(25deg)")
        .unwrap();
    cx.update().unwrap();
    assert_eq!(
        cx.render(),
        Err(Error::UnsupportedRenderFeature(RenderFeature::Perspective))
    );

    cx.set_property(doc, "fx", "transform", "none").unwrap();
    assert!(!frame(&mut cx).batches.is_empty());
}

fn pointer_fixture() -> (Context, DocumentId) {
    let mut cx = Context::new([110, 60], 1.0).unwrap();
    let doc = cx.load_document(
        "ui/pointer.rml",
        r#"<rml><head/><body><button id="open"><span/></button><button id="other"/>
           <label id="shortcut" for="open"/></body></rml>"#,
        "body { width: 100%; height: 100%; pointer-events: none; }
         button, #shortcut { position: absolute; top: 10px; width: 24px; height: 18px; pointer-events: auto; }
         #open { left: 10px; background-color: #102030; }
         #open:hover { background-color: #306090; }
         #open:active { background-color: #a01020; }
         #open span { display: block; margin: 4px; width: 9px; height: 9px; background-color: #ffffff; }
         #other { left: 42px; }
         #shortcut { left: 72px; }",
    ).unwrap();
    cx.show(doc).unwrap();
    (cx, doc)
}

#[test]
fn primary_pointer_drives_native_hover_and_click_targets() {
    use PointerInput::*;

    let _guard = serial();
    let (mut cx, doc) = pointer_fixture();
    let over_anonymous_child = Move([16.75, 17.25]);
    assert_eq!(
        cx.process_pointer(over_anonymous_child),
        Err(Error::UpdateRequired)
    );
    cx.update().unwrap();
    assert_eq!(
        cx.process_pointer(over_anonymous_child),
        Err(Error::RenderRequired)
    );
    batch_with_color(&cx.render().unwrap(), [16, 32, 48, 255]);

    let no_click = PointerResponse {
        consumed: true,
        activation: None,
    };
    assert_eq!(cx.process_pointer(over_anonymous_child).unwrap(), no_click);
    assert_eq!(cx.render(), Err(Error::UpdateRequired));
    batch_with_color(&frame(&mut cx), [48, 96, 144, 255]);

    assert_eq!(cx.process_pointer(PrimaryDown).unwrap(), no_click);
    let clicked = cx.process_pointer(PrimaryUp).unwrap();
    let expected = Some(Hit {
        document: doc,
        element_id: Some("open".into()),
    });
    assert!(clicked.consumed);
    assert_eq!(clicked.activation, expected);
    assert_eq!(
        cx.process_pointer(PrimaryUp).unwrap(),
        PointerResponse::default()
    );

    // A native <label> stops the original click and forwards it to its control.
    // Routing by a second coordinate hit test would incorrectly return "shortcut".
    frame(&mut cx);
    assert_eq!(
        cx.hit_test([80.0, 15.0])
            .unwrap()
            .unwrap()
            .element_id
            .as_deref(),
        Some("shortcut")
    );
    assert_eq!(cx.process_pointer(Move([80.0, 15.0])).unwrap(), no_click);
    assert_eq!(cx.process_pointer(PrimaryDown).unwrap(), no_click);
    let forwarded = cx.process_pointer(PrimaryUp).unwrap();
    cx.close_document(doc).unwrap();
    drop(cx);
    assert_eq!(forwarded.activation, expected);
    assert_eq!(clicked.activation, expected);
}

#[test]
fn pointer_leave_and_viewport_exit_clear_hover_and_cancel_presses() {
    use PointerInput::*;

    let _guard = serial();
    let (mut cx, doc) = pointer_fixture();
    frame(&mut cx);
    assert_eq!(
        cx.process_pointer(PrimaryDown).unwrap(),
        PointerResponse::default()
    );
    for leave in [Leave, Move([110.0, 15.0])] {
        cx.process_pointer(Move([16.0, 17.0])).unwrap();
        cx.process_pointer(PrimaryDown).unwrap();
        batch_with_color(&frame(&mut cx), [160, 16, 32, 255]);

        // The host can gate input even if it already mutated the document this tick.
        cx.set_class(doc, "open", "extra", true).unwrap();
        assert_eq!(
            cx.process_pointer(leave).unwrap(),
            PointerResponse::default()
        );
        batch_with_color(&frame(&mut cx), [16, 32, 48, 255]);

        cx.process_pointer(Move([16.0, 17.0])).unwrap();
        assert_eq!(
            cx.process_pointer(PrimaryUp).unwrap(),
            PointerResponse::default()
        );
        batch_with_color(&frame(&mut cx), [48, 96, 144, 255]);
    }

    cx.process_pointer(PrimaryDown).unwrap();
    cx.process_pointer(Move([50.0, 15.0])).unwrap();
    assert_eq!(cx.process_pointer(PrimaryUp).unwrap().activation, None);

    cx.process_pointer(Move([16.0, 17.0])).unwrap();
    cx.process_pointer(PrimaryDown).unwrap();
    assert_eq!(
        cx.process_pointer(PrimaryUp)
            .unwrap()
            .activation
            .unwrap()
            .element_id
            .as_deref(),
        Some("open")
    );
}

#[test]
fn fractional_wheel_scrolls_the_tracker_under_the_pointer() {
    use std::time::{Duration, Instant};
    use PointerInput::*;

    let _guard = serial();
    let mut cx = Context::new([120, 100], 1.0).unwrap();
    let doc = cx
        .load_document(
            "ui/tracker.rml",
            r#"<rml><head/><body><div id="tracker"><div id="content"/></div></body></rml>"#,
            "body { width: 100%; height: 100%; pointer-events: none; }
         #tracker { position: absolute; left: 10px; top: 10px; width: 70px; height: 40px;
                    overflow-y: auto; pointer-events: auto; }
         #content { display: block; width: 50px; height: 200px; background-color: #224466; }",
        )
        .unwrap();
    cx.show(doc).unwrap();
    frame(&mut cx);
    let top = cx.element_box(doc, "content").unwrap().unwrap().min[1];
    assert_eq!(
        cx.process_pointer(Wheel([0.0, 0.5])).unwrap(),
        PointerResponse::default()
    );
    assert_eq!(
        cx.process_pointer(Move([f32::NAN, 1.0])),
        Err(Error::InvalidInput("pointer position"))
    );
    assert_eq!(
        cx.process_pointer(Wheel([0.0, f32::INFINITY])),
        Err(Error::InvalidInput("wheel delta"))
    );
    cx.process_pointer(Move([20.0, 20.0])).unwrap();

    for (delta, expected_top) in [(0.5, top - 40.0), (-0.25, top - 20.0)] {
        let wheel = cx.process_pointer(Wheel([0.0, delta])).unwrap();
        assert_eq!(
            wheel,
            PointerResponse {
                consumed: true,
                activation: None
            }
        );
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            frame(&mut cx);
            let y = cx.element_box(doc, "content").unwrap().unwrap().min[1];
            if (y - expected_top).abs() < 0.02 {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "wheel {delta} moved content to {y}, expected {expected_top}"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    cx.process_pointer(Leave).unwrap();
    assert_eq!(
        cx.process_pointer(Wheel([0.0, 0.5])).unwrap(),
        PointerResponse::default()
    );
    frame(&mut cx);
    assert_eq!(
        cx.element_box(doc, "content").unwrap().unwrap().min[1],
        top - 20.0
    );
}

#[test]
fn native_select_value_tracks_pointer_without_resetting_focus_or_popup() {
    use PointerInput::*;

    let _guard = serial();
    let mut cx = Context::new([160, 120], 1.0).unwrap();
    cx.load_font_memory(
        include_bytes!(env!("ROSE_RMLUI_TEST_FONT")),
        "FormTest",
        FontOptions::default(),
    )
    .unwrap();
    let doc = cx
        .load_document(
            "ui/select.rml",
            r#"<rml><head/><body><select id="quality" value="01">
                 <option value="01">Low</option>
                 <option id="middle" value="20">Middle</option>
                 <option value="30">High</option>
               </select><div id="plain"/></body></rml>"#,
            "body { width: 100%; height: 100%; font-family: FormTest; font-size: 13px;
                    pointer-events: none; }
             select { position: absolute; left: 10px; top: 10px; width: 100px; height: 20px;
                      pointer-events: auto; }
             select:focus { background-color: #123456; }
             select:disabled { background-color: #203040; }
             select selectvalue { margin-right: 20px; height: 20px; }
             select selectarrow { width: 20px; height: 20px; background-color: #305060; }
             select selectarrow:checked { background-color: #406080; }
             select selectbox { background-color: #603030; }
             select selectbox option { height: 20px; }",
        )
        .unwrap();
    assert_eq!(cx.form_value(doc, "quality").unwrap(), "01");
    assert_eq!(cx.form_value(doc, "plain"), Err(Error::NotFormControl));
    assert_eq!(
        cx.set_form_control(doc, "plain", "20", true),
        Err(Error::NotFormControl)
    );
    assert_eq!(cx.form_value(doc, "missing"), Err(Error::ElementNotFound));
    assert_eq!(
        cx.set_form_control(doc, "quality", "1", true),
        Err(Error::InvalidInput("form value"))
    );

    let click = |cx: &mut Context, pos| {
        cx.process_pointer(Move(pos)).unwrap();
        cx.process_pointer(PrimaryDown).unwrap();
        cx.process_pointer(PrimaryUp).unwrap()
    };
    let arrow = [100.0, 18.0];
    let middle_option = [20.0, 60.0];
    cx.show(doc).unwrap();
    frame(&mut cx);
    assert_eq!(cx.hit_test(middle_option).unwrap(), None);

    click(&mut cx, arrow);
    let open = frame(&mut cx);
    batch_with_color(&open, [18, 52, 86, 255]); // :focus
    batch_with_color(&open, [64, 96, 128, 255]); // selectarrow:checked
    let option_hit = Some(Hit {
        document: doc,
        element_id: Some("middle".into()),
    });
    assert_eq!(cx.hit_test(middle_option).unwrap(), option_hit);
    cx.set_form_control(doc, "quality", "01", false).unwrap();
    assert_eq!(cx.hit_test(middle_option).unwrap(), option_hit);

    cx.set_form_control(doc, "quality", "30", false).unwrap();
    assert_eq!(cx.form_value(doc, "quality").unwrap(), "30");
    let still_open = frame(&mut cx);
    batch_with_color(&still_open, [18, 52, 86, 255]);
    batch_with_color(&still_open, [64, 96, 128, 255]);
    assert_eq!(cx.hit_test(middle_option).unwrap(), option_hit);

    // The option itself consumes the click, but its value is already live.
    assert_eq!(click(&mut cx, middle_option).activation, None);
    let selected = cx.form_value(doc, "quality").unwrap();
    assert_eq!(selected, "20");
    assert_eq!(cx.render(), Err(Error::UpdateRequired));
    frame(&mut cx);
    assert_eq!(cx.hit_test(middle_option).unwrap(), None);

    click(&mut cx, arrow);
    frame(&mut cx);
    assert_eq!(cx.hit_test(middle_option).unwrap(), option_hit);
    cx.set_form_control(doc, "quality", "20", true).unwrap();
    batch_with_color(&frame(&mut cx), [32, 48, 64, 255]); // :disabled
    click(&mut cx, arrow);
    frame(&mut cx);
    assert_eq!(cx.hit_test(middle_option).unwrap(), None);
    assert_eq!(cx.form_value(doc, "quality").unwrap(), selected);

    cx.close_document(doc).unwrap();
    assert_eq!(cx.form_value(doc, "quality"), Err(Error::DocumentNotFound));
    assert_eq!(
        cx.set_form_control(doc, "quality", "01", false),
        Err(Error::DocumentNotFound)
    );
    drop(cx);
    assert_eq!(selected, "20");
}

#[test]
fn native_range_value_updates_during_pointer_drag_and_honors_disabled() {
    use PointerInput::*;

    let _guard = serial();
    let mut cx = Context::new([160, 60], 1.0).unwrap();
    let doc = cx
        .load_document(
            "ui/range.rml",
            r#"<rml><head/><body>
                 <input id="level" type="range" min="0" max="10.1" step="0.5" value="2"/>
               </body></rml>"#,
            "body { width: 100%; height: 100%; pointer-events: none; }
             input.range { position: absolute; left: 10px; top: 10px; width: 110px; height: 18px;
                           pointer-events: auto; }
             input.range slidertrack { height: 18px; background-color: #204060; }
             input.range sliderbar { width: 10px; height: 18px; background-color: #306080; }
             input.range sliderarrowdec, input.range sliderarrowinc { width: 0px; height: 0px; }
             input.range:disabled sliderbar { background-color: #707070; }",
        )
        .unwrap();
    assert_eq!(cx.form_value(doc, "level").unwrap(), "2.000000");
    for invalid in ["NaN", "5px", "1\0", ""] {
        assert_eq!(
            cx.set_form_control(doc, "level", invalid, true),
            Err(Error::InvalidInput("form value"))
        );
    }
    cx.show(doc).unwrap();
    frame(&mut cx);

    cx.process_pointer(Move([65.0, 18.0])).unwrap();
    cx.process_pointer(PrimaryDown).unwrap();
    assert_eq!(cx.form_value(doc, "level").unwrap(), "5.000000");
    cx.set_form_control(doc, "level", "5", false).unwrap();
    cx.process_pointer(Move([91.0, 18.0])).unwrap();
    assert_eq!(cx.form_value(doc, "level").unwrap(), "7.500000");
    cx.process_pointer(PrimaryUp).unwrap();
    assert_eq!(cx.form_value(doc, "level").unwrap(), "7.500000");

    cx.set_form_control(doc, "level", "16", true).unwrap();
    assert_eq!(cx.form_value(doc, "level").unwrap(), "10.000000");
    batch_with_color(&frame(&mut cx), [112, 112, 112, 255]);
    // The upper bound is off-step: clamping and snapping again leaves it at 10.
    cx.set_form_control(doc, "level", "16", true).unwrap();
    cx.process_pointer(Move([35.0, 18.0])).unwrap();
    cx.process_pointer(PrimaryDown).unwrap();
    cx.process_pointer(PrimaryUp).unwrap();
    assert_eq!(cx.form_value(doc, "level").unwrap(), "10.000000");

    cx.set_form_control(doc, "level", "7.24", false).unwrap();
    assert_eq!(cx.form_value(doc, "level").unwrap(), "7.000000");
    batch_with_color(&frame(&mut cx), [48, 96, 128, 255]);
    cx.process_pointer(Move([35.0, 18.0])).unwrap();
    cx.process_pointer(PrimaryDown).unwrap();
    cx.process_pointer(PrimaryUp).unwrap();
    assert_eq!(cx.form_value(doc, "level").unwrap(), "2.000000");
}
