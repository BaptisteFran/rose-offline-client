# rose-rmlui

A standalone Rust/C++ bridge to **RmlUi 6.2** for the native RoseBrowser client. RmlUi owns layout, styling, text shaping with its default font engine, and draw order; the Rust host composites the meshes and owns gameplay dispatch. This crate has no WebView, egui/Bevy dependency, window, GPU backend, or game assets. A host can opt into it as an optional Cargo path dependency; nothing in the parent client enables it by default.

## Setup and offline build

Requires Rust 1.82+, Git, CMake 3.16+, a C/C++17 toolchain (on macOS, the Xcode Command Line Tools are enough), `pkg-config`, and shared FreeType with development headers. On Apple Silicon with Homebrew, install missing dependencies with `brew install cmake pkgconf freetype`. Validated on native `aarch64-apple-darwin` with CMake 4.0.3 and Apple Clang. Native Linux builds use the system `libstdc++`.

From the `RoseBrowser` root:

```sh
cd rose-offline-client/rose-rmlui
sh scripts/prepare-rmlui.sh
cargo build --offline --target-dir ../target/rose-rmlui/cargo
cargo test --offline --target-dir ../target/rose-rmlui/cargo
```

Only the explicit setup script can fetch source. It shallow-fetches the official [`2230d1a6e8e0848ed87a5761e2a5160b2a175ba4`](https://github.com/mikke89/RmlUi/commit/2230d1a6e8e0848ed87a5761e2a5160b2a175ba4) release commit into `rose-offline-client/target/rose-rmlui/rmlui-6.2/` and reuses an existing pinned checkout. Alternatively, set `RMLUI_SOURCE_DIR` to the absolute path of a clean local Git checkout of that exact commit. No source tree or fonts are vendored and the Cargo build never fetches anything; it checks the pin and invokes CMake locally. CMake builds static `rose_rmlui_bridge` and `rmlui` (core only); by default the final executable links the system C++ runtime and shared FreeType. Keep the upstream license notices when redistributing; the game prints the RmlUi and FreeType notices with `--licenses`. The offline unit tests use the pinned checkout's `Samples/assets/LatoLatin-Regular.ttf` and require neither a display nor a system font.

For a Cargo cross-build targeting Linux, set `CMAKE_TOOLCHAIN_FILE` to the absolute path of a toolchain file for that target. Use target C/C++ compilers, the GNU C++ ABI (`libstdc++`), and a target sysroot with shared FreeType. Point `PKG_CONFIG_SYSROOT_DIR` and `PKG_CONFIG_LIBDIR` at that sysroot and configure Cargo's target linker to use the same toolchain; host FreeType and host C++ libraries cannot be used. Validate the resulting executable on Linux before signing a release.

### Portable macOS builds

The updater installs only a game executable and asset packs, so a published macOS game must not depend on Homebrew dylibs. Build FreeType for the game’s architecture and deployment target with `BUILD_SHARED_LIBS=OFF` and `FT_DISABLE_HARFBUZZ`, `FT_DISABLE_BROTLI`, `FT_DISABLE_PNG`, `FT_DISABLE_BZIP2`, and `FT_DISABLE_ZLIB` all set to `ON`. Set `PKG_CONFIG_LIBDIR` to that installation’s `lib/pkgconfig` (clear `PKG_CONFIG_PATH`) and select its `lib/libfreetype.a` through `FREETYPE_LIBRARY_RELEASE` in your CMake toolchain file. Set `CMAKE_OSX_ARCHITECTURES`, `SDKROOT`/`CMAKE_OSX_SYSROOT`, and `MACOSX_DEPLOYMENT_TARGET`/`CMAKE_OSX_DEPLOYMENT_TARGET` consistently for Cargo and CMake. Cross-building to the other Mac architecture requires an absolute `CMAKE_TOOLCHAIN_FILE`.

Build the game with `--features rmlui,packed-assets`. Check `otool -L` for system libraries only and run the packaged `--check-assets` on macOS before signing the update.

## Host API

Every fallible method returns `rose_rmlui::Result<T>` (`Result<T, Error>`). `Context` is **neither `Send` nor `Sync`** and owns the one active RmlUi runtime. Create, drive and drop it on the host UI thread. A second `Context::new` fails with `Error::ContextInUse`; a new context can be created after drop. Do not initialize a separate RmlUi runtime in the same process.

| Call | Contract |
| --- | --- |
| `Context::new([width, height], dp_ratio) -> Result<Context>` | Framebuffer dimensions of 1–32,768 pixels per axis and a ratio in `[1/64, 64]`. `dimensions`, `set_dimensions`, `dp_ratio`, `set_dp_ratio` are available after creation. The ratio scales RCSS `dp`, not `px`. |
| `load_font_path(path: impl AsRef<Path>, fallback: bool)`, `load_font_memory(bytes: &[u8], family: &str, options: FontOptions)` | Load trusted fonts before the documents that use them. The file API uses embedded face metadata; the memory API copies bytes and binds a family name. Both load the first face. `FontOptions { style: FontStyle::{Normal, Italic}, weight: u16, fallback: bool }`; weight 0 is automatic. |
| `register_external_texture(source: &str, size: [u32; 2]) -> Result<TextureId>` | Register an image's resolved source and natural pixel size (1–32,768 per axis). Do this before loading documents that reference it. Re-registering the same source and size is idempotent; another size is an error. |
| `load_document(source: &str, rml: &str, rcss: &str) -> Result<DocumentId>` | Load hidden, complete RML, including its own `<style>` or links. Extra RCSS cascades after document styles; pass `""` to omit it. `source` is the virtual path and resolution base for both strings. |
| `show(doc)`, `hide(doc)`, `close_document(doc)` | Show non-modally without requesting focus, hide, or invalidate the handle and unload at the next update. |
| `set_text(doc, id, text)`, `inner_rml(doc, id) -> Result<String>` | Use literal element IDs (not selectors). `set_text` replaces the element's children with literal text; no markup, entities, or bindings are interpreted. RmlUi escapes it in markup serialization. This is for labels, not form values. `inner_rml` is not a sanitizer. |
| `set_inner_rml(doc, id, rml)`, `set_property(doc, id, name, value)`, `set_class(doc, id, name, enabled)` | Trusted RML fragment, local RCSS property override, or single class toggle. A rejected property gives `Error::InvalidProperty`. |
| `form_value(doc, id) -> Result<String>`, `set_form_control(doc, id, value, disabled)` | Read the live native form value or set the value and disabled state in place by literal element ID. Non-form elements give `Error::NotFormControl`. See [native form controls](#native-form-controls). |
| `update()`, `render() -> Result<Frame>` | Call `update` after changes and on UI ticks (RmlUi's clock is monotonic). Then call `render`; it does not implicitly update or access a GPU. |
| `scroll_to_bottom(doc, id)` | Move a laid-out vertical container to its end. Call after `update` and before `render`, for example after replacing a chat history. |
| `element_box(doc, id) -> Result<Option<Rect>>`, `hit_test([x, y]) -> Result<Option<Hit>>` | Query after a successful `update` **and** `render`; RmlUi finalizes transforms during rendering. `Rect { min: [f32; 2], max: [f32; 2] }` is the primary transformed border-box AABB, before clipping. It is absent for a hidden or unprojectable element. `Hit { document: DocumentId, element_id: Option<String> }` uses RmlUi's native topmost hit and the nearest ID on its ancestor chain, including the element itself. |
| `process_pointer(input: PointerInput) -> Result<PointerResponse>` | Forward hover, primary button, and fractional wheel input. Returns owned activation information after the native call. See [pointer routing](#pointer-routing). |

For example, initialize once with an app font, then keep the context and document ID across frames:

```rust
use rose_rmlui::{Context, DocumentId, FontOptions, Frame, Result};

fn init_hud(font: &[u8]) -> Result<(Context, DocumentId)> {
    let mut ui = Context::new([1280, 720], 1.0)?;
    ui.load_font_memory(font, "Hud", FontOptions::default())?;
    let doc = ui.load_document(
        "hud/status.rml",
        r#"<rml><head/><body><div id="health"/></body></rml>"#,
        "#health { display: block; width: 120dp; height: 24dp;
                   font-family: Hud; color: white; background-color: #303846; }",
    )?;
    ui.show(doc)?;
    Ok((ui, doc))
}

fn hud_frame(ui: &mut Context, doc: DocumentId, hp: &str) -> Result<Frame> {
    ui.set_text(doc, "health", hp)?;
    ui.update()?;
    ui.render()
}
```

## Pointer routing

```rust
pub enum PointerInput {
    Move([f32; 2]),
    Leave,
    PrimaryDown,
    PrimaryUp,
    Wheel([f32; 2]),
}

pub struct PointerResponse {
    pub consumed: bool,
    pub activation: Option<Hit>,
}
```

Call `Context::process_pointer(&mut self, input: PointerInput) -> Result<PointerResponse>` on the UI thread after the initial `update` and `render`. Feed an ordered batch against the last rendered layout, then apply host changes and call `update` and `render` once to paint the new state. After a document/layout mutation or a bare `update`, render the new layout before forwarding more input. `Leave` is always allowed.

- `Move` takes top-left-origin framebuffer pixels, as does `hit_test`. Subtract the view origin and multiply egui points by pixels per point. Positions must be finite; move coordinates are floored for RmlUi. Moving outside the half-open viewport is equivalent to `Leave`.
- Send `Move` before button/wheel input starts. Buttons and wheel use the last move position; duplicate downs, unmatched ups and button/wheel input without a current pointer are ignored. While a native window or modal overlaps the view, stop forwarding input and send `Leave` to clear `:hover` and cancel any held press. A viewport resize also clears the pointer. Send a new `Move` when routing resumes; an up for the canceled press cannot activate anything.
- Wheel deltas are fractional `[horizontal, vertical]` units, positive right/down, with magnitude at most 32,768 per axis. RmlUi 6.2 uses 80dp per unit: to forward framebuffer scroll pixels, use the right/down sign convention and divide by `80 * dp_ratio`. Keep ticking `update`/`render` for smooth scrolling.
- `consumed` is RmlUi's interaction/scroll handling hint, not an action signal. On `PrimaryUp`, `activation` may contain the first primary `click` that bubbled to the context. It contains the event target's document and nearest nonempty element ID, not a second coordinate hit test. A click may have no element ID. Check both the document and a known actionable ID before dispatching anything in the host. A full-screen RML body can capture empty space; use RCSS `pointer-events: none` on passive areas and `pointer-events: auto` on actionable groups when you want click-through.

The bridge forwards no keyboard, text input, modifiers, other mouse buttons, or IME, and never invokes gameplay callbacks.

## Native form controls

Read `form_value` immediately after `process_pointer`, before `update` or `render`. A select option can consume its click before the bridge sees an activation, and a range can change while the primary button is held. Poll the form value rather than treating `activation` as a change notification. After opening a dropdown, `update` and `render` before sending pointer input over its options so RmlUi can lay out the popup.

- `<select>` uses exact option value strings, not labels, indices, or numbers. For example, `<option value="01">Low</option>` returns `"01"`, not `"1"`. Give options explicit, distinct `value` attributes. An unmatched new value gives `Error::InvalidInput("form value")`.
- `<input type="range">` takes a finite number string such as `"50"` or `"0.25"`. Set `min`, `max`, and `step` in RML (defaults `0`, `100`, and `1`). RmlUi snaps and clamps the value and returns it with six fractional digits, e.g. `"50.000000"`; parse it as a float, not an integer string.
- `set_form_control` does not replace the control, steal focus, or close an enabled dropdown when its value is synchronized. An unchanged value and disabled flag skip the native setters, so they do not emit `change` or invalidate the current layout. Actual changes require the usual `update`/`render` before further pointer input. Disabling a control may move focus and closes its select popup if open.

Use the RmlUi-generated RCSS tags `selectvalue` (current label), `selectarrow`, `selectbox` (popup), and `selectbox option`. For example, `select selectarrow:checked` targets the open state and `select selectbox option:checked` targets the selected row. RmlUi automatically adds the `range` class to `<input type="range">`: scope styles to `input.range slidertrack`, `input.range sliderprogress`, `input.range sliderbar` (thumb), and `input.range sliderarrowdec` / `sliderarrowinc` (optional end buttons, which can be sized to `0px`). Style disabled parts through the parent, e.g. `select:disabled selectarrow` or `input.range:disabled sliderbar`.

## Compositing snapshots

- `Frame { dimensions: [u32; 2], batches: Vec<DrawBatch>, textures: Vec<Texture> }` is owned and remains valid after another update, render, or context drop. `DocumentId` and `TextureId` are opaque, `Copy`, `Eq`, `Hash` keys and are not recycled.
- `DrawBatch { clip: ClipRect, texture: Option<TextureId>, vertices: Vec<Vertex>, indices: Vec<u32> }`. `ClipRect { min: [u32; 2], max: [u32; 2] }` is a half-open viewport-clamped scissor in framebuffer pixels. Apply the scissor in the host; the triangles themselves can extend outside it. Replay in provided order, with indices local to that batch. Use a white texture for `None` if the pipeline needs a texture for every draw.
- `Vertex { position: [f32; 2], uv: [f32; 2], rgba: [u8; 4] }`. Positions are top-left-origin context pixels, with native translation and affine transform already applied. For egui, convert both positions and clip bounds to logical points (divide by pixels per point, then add the view origin). Use the UVs as given and use premultiplied alpha blending; the color bytes are already premultiplied (`Color32::from_rgba_premultiplied`, not `from_rgba_unmultiplied`).
- `Texture { id: TextureId, size: [u32; 2], data: TextureData }`. `TextureData::Generated { rgba: Arc<[u8]> }` is tightly packed row-major premultiplied RGBA8, top row first (e.g. glyph atlases). Consecutive frames referencing a generated ID share its pixels. `TextureData::External { source: String }` is a host image key, not pixels; supply a premultiplied GPU image with the agreed size. `textures` is the complete set of referenced textures for that frame, not an upload/release event stream. Cache uploads by ID and evict when no frames that use them remain queued.
- A source such as `<img src="icons/hp.tga"/>` in `ui/hud.rml` resolves to `ui/icons/hp.tga`. RmlUi also passes sources starting with `?` through unchanged; e.g. register `?hud-atlas` for `src="?hud-atlas"`. The bridge does not decode or fetch images. Missing registrations use RmlUi's missing-image behavior and may be cached by RmlUi as a failed load.

### Scope

Use trusted application RML/RCSS/formatting and local fonts. RmlUi can use its default file interface for linked RCSS/templates and font paths; this is not a sandbox or strict markup validator. The default FreeType font engine is used, not browser text shaping. The capture supports ordinary textured/untextured triangles, solid colors/borders, rectangular scissor clipping, paint order, and affine transforms. There is no stencil, offscreen layering, custom shader, or perspective-correct interpolation in the snapshot format. If RmlUi requests those operations during a capture (e.g. overflow under a rotated or rounded clip mask, box shadows, filters, shader decorators, or a perspective transform with varying `w`), `render` returns `Error::UnsupportedRenderFeature` instead of a partial or misclipped frame. Existing client HUD assets/layout and the egui GPU integration are outside this crate.
