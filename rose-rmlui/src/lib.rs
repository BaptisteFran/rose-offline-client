//! A headless RmlUi 6.2 context with owned draw snapshots for a host compositor.
//! All RML, RCSS, and fonts must be trusted app assets. Use [`Context::set_text`]
//! for runtime or player-provided text. There is no gameplay or window backend.

#![deny(unsafe_op_in_unsafe_fn)]

mod ffi;
#[cfg(test)]
mod tests;

use std::{
    collections::{HashMap, HashSet},
    fmt,
    marker::PhantomData,
    mem::MaybeUninit,
    os::unix::ffi::OsStrExt,
    path::Path,
    ptr::NonNull,
    rc::Rc,
    slice, str,
    sync::{Arc, Mutex, MutexGuard, TryLockError},
};

pub type Result<T> = std::result::Result<T, Error>;

/// Upstream license notice for redistribution of the bundled RmlUi core.
pub const LICENSE: &str = include_str!(env!("ROSE_RMLUI_LICENSE"));

/// Upstream notice for portable builds that include FreeType.
pub const FREETYPE_LICENSE: &str = include_str!("../FREETYPE-LICENSE.txt");

/// An opaque document handle. Closing the document or dropping its context invalidates it.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct DocumentId(u64);

/// An opaque texture key for the host's GPU cache. IDs are not recycled.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct TextureId(usize);

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum FontStyle {
    #[default]
    Normal,
    Italic,
}

/// Metadata for a face loaded from bytes. The first face in the file is used.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct FontOptions {
    pub style: FontStyle,
    /// RmlUi weight (0 = automatic, otherwise 1–1000; e.g. 400 or 700).
    pub weight: u16,
    pub fallback: bool,
}

/// Half-open scissor rectangle in context pixels, clamped to the viewport.
#[repr(C)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ClipRect {
    pub min: [u32; 2],
    pub max: [u32; 2],
}

/// Axis-aligned bounds in context pixels, with origin at the top left.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub min: [f32; 2],
    pub max: [f32; 2],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Vertex {
    /// Context pixels after applying RmlUi's translation and transform.
    pub position: [f32; 2],
    pub uv: [f32; 2],
    /// RmlUi's 8-bit premultiplied RGBA. Do not premultiply again.
    pub rgba: [u8; 4],
}

#[derive(Clone, Debug, PartialEq)]
pub struct DrawBatch {
    pub clip: ClipRect,
    /// `None` for untextured geometry. Use a white texture if your pipeline requires one.
    pub texture: Option<TextureId>,
    pub vertices: Vec<Vertex>,
    /// Triangle list, local to `vertices`.
    pub indices: Vec<u32>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum TextureData {
    /// Row-major, tightly packed 8-bit premultiplied RGBA, top row first.
    Generated { rgba: Arc<[u8]> },
    /// The exact key passed to `register_external_texture`. The host supplies the image.
    External { source: String },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Texture {
    pub id: TextureId,
    pub size: [u32; 2],
    pub data: TextureData,
}

/// Owned after `render` returns, independent of the context and later frames.
#[derive(Clone, Debug, PartialEq)]
pub struct Frame {
    pub dimensions: [u32; 2],
    /// Back to front; replay in this order without regrouping by texture.
    pub batches: Vec<DrawBatch>,
    /// Every referenced texture, once, in first-use order (not a delta).
    pub textures: Vec<Texture>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Hit {
    pub document: DocumentId,
    /// Closest ancestor (including the target itself) with a nonempty ID.
    /// `None` means the target's chain within the document had no ID.
    pub element_id: Option<String>,
}

/// Pointer input in the host's event order. Only the primary button is forwarded.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PointerInput {
    /// Top-left-origin framebuffer pixels. Fractions are floored; outside is `Leave`.
    Move([f32; 2]),
    /// Clear hover and cancel an outstanding press, including when host UI takes over.
    Leave,
    PrimaryDown,
    PrimaryUp,
    /// Fractional RmlUi wheel units `[x, y]`, positive right/down (1 unit = 80dp).
    Wheel([f32; 2]),
}

/// The owned result of processing one pointer input. No callbacks into Rust occur.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct PointerResponse {
    /// RmlUi's interaction/scroll handling hint. False for leave and ignored inputs.
    pub consumed: bool,
    /// The first native primary `click` that bubbled to the context during this
    /// `PrimaryUp`, if any. This is the native event target, not a second hit test.
    pub activation: Option<Hit>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RenderFeature {
    ClipMask,
    Layers,
    Shader,
    Perspective,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    ContextInUse,
    InitFailed,
    InvalidInput(&'static str),
    FontLoadFailed,
    DocumentLoadFailed,
    StylesheetLoadFailed,
    DocumentNotFound,
    ElementNotFound,
    NotFormControl,
    InvalidProperty,
    TextureSizeConflict,
    UpdateRequired,
    RenderRequired,
    UnsupportedRenderFeature(RenderFeature),
    NativeFailure,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::ContextInUse => "an RmlUi context is already active",
            Self::InitFailed => "failed to initialize RmlUi",
            Self::InvalidInput(field) => return write!(f, "invalid RmlUi input: {field}"),
            Self::FontLoadFailed => "RmlUi failed to load the font face",
            Self::DocumentLoadFailed => "RmlUi failed to load the document",
            Self::StylesheetLoadFailed => "RmlUi failed to load the additional RCSS",
            Self::DocumentNotFound => "unknown or closed RmlUi document",
            Self::ElementNotFound => "element ID not found in the document",
            Self::NotFormControl => "element is not an RmlUi form control",
            Self::InvalidProperty => "RmlUi rejected the property name or value",
            Self::TextureSizeConflict => {
                "that external texture source already has a different size"
            }
            Self::UpdateRequired => "call Context::update before rendering or querying layout",
            Self::RenderRequired => "call Context::render before querying the current layout",
            Self::UnsupportedRenderFeature(feature) => {
                return write!(f, "RmlUi mesh snapshots do not support {feature:?}");
            }
            Self::NativeFailure => "RmlUi failed to produce a valid result",
        })
    }
}

impl std::error::Error for Error {}

static ACTIVE_CONTEXT: Mutex<()> = Mutex::new(());

#[derive(PartialEq)]
enum Layout {
    Dirty,
    Updated,
    Rendered,
    // Input can continue against the rendered layout, but visual state needs an update.
    PointerPending,
}

/// Owns the sole RmlUi runtime/context in the process. Create and use it on the
/// same host UI thread. `DocumentId`s and owned frames can outlive a borrow of
/// this object, but no RmlUi pointers are exposed.
///
/// ```compile_fail
/// fn assert_send<T: Send>() {}
/// assert_send::<rose_rmlui::Context>();
/// ```
/// ```compile_fail
/// fn assert_sync<T: Sync>() {}
/// assert_sync::<rose_rmlui::Context>();
/// ```
pub struct Context {
    raw: NonNull<ffi::Bridge>,
    dimensions: [u32; 2],
    dp_ratio: f32,
    layout: Layout,
    generated: HashMap<TextureId, Arc<[u8]>>,
    _runtime: MutexGuard<'static, ()>,
    _thread_bound: PhantomData<Rc<()>>,
}

impl Context {
    pub fn new(dimensions: [u32; 2], dp_ratio: f32) -> Result<Self> {
        let [width, height] = checked_size(dimensions, "dimensions")?;
        check_dp_ratio(dp_ratio)?;
        let runtime = match ACTIVE_CONTEXT.try_lock() {
            Ok(guard) => guard,
            Err(TryLockError::WouldBlock) => return Err(Error::ContextInUse),
            // Context::drop still shuts RmlUi down during Rust unwinding.
            Err(TryLockError::Poisoned(err)) => err.into_inner(),
        };
        // SAFETY: the guard gives exclusive access to RmlUi's global runtime.
        let raw = NonNull::new(unsafe { ffi::rr_create(width, height, dp_ratio) })
            .ok_or(Error::InitFailed)?;
        Ok(Self {
            raw,
            dimensions,
            dp_ratio,
            layout: Layout::Dirty,
            generated: HashMap::new(),
            _runtime: runtime,
            _thread_bound: PhantomData,
        })
    }

    pub fn dimensions(&self) -> [u32; 2] {
        self.dimensions
    }

    pub fn dp_ratio(&self) -> f32 {
        self.dp_ratio
    }

    /// Set the framebuffer dimensions, not the egui logical point size.
    /// A size change also clears hover and cancels any in-flight pointer press.
    pub fn set_dimensions(&mut self, dimensions: [u32; 2]) -> Result<()> {
        let [width, height] = checked_size(dimensions, "dimensions")?;
        if self.dimensions != dimensions {
            unsafe { ffi::rr_set_dimensions(self.raw.as_ptr(), width, height) };
            self.dimensions = dimensions;
            self.layout = Layout::Dirty;
        }
        Ok(())
    }

    /// Set the scaling of RCSS `dp` units. RCSS `px` units are not scaled by this.
    pub fn set_dp_ratio(&mut self, dp_ratio: f32) -> Result<()> {
        check_dp_ratio(dp_ratio)?;
        if self.dp_ratio != dp_ratio {
            unsafe { ffi::rr_set_dp_ratio(self.raw.as_ptr(), dp_ratio) };
            self.dp_ratio = dp_ratio;
            self.layout = Layout::Dirty;
        }
        Ok(())
    }

    /// Load the first face of a trusted local font file using its embedded metadata.
    pub fn load_font_path(&mut self, path: impl AsRef<Path>, fallback: bool) -> Result<()> {
        let path = path.as_ref().as_os_str().as_bytes();
        check_input(path, false, "font path")?;
        self.layout = Layout::Dirty;
        status(unsafe {
            ffi::rr_load_font_path(self.raw.as_ptr(), ffi::Bytes::new(path), fallback)
        })
    }

    /// Copy an app-provided font. The native copy remains valid until shutdown.
    pub fn load_font_memory(
        &mut self,
        bytes: &[u8],
        family: &str,
        options: FontOptions,
    ) -> Result<()> {
        if bytes.is_empty() || options.weight > 1000 {
            return Err(Error::InvalidInput("font bytes or weight"));
        }
        let family = input(family, false, "font family")?;
        self.layout = Layout::Dirty;
        status(unsafe {
            ffi::rr_load_font_memory(
                self.raw.as_ptr(),
                ffi::Bytes::new(bytes),
                family,
                options.style == FontStyle::Italic,
                options.weight,
                options.fallback,
            )
        })
    }

    /// Register the resolved RmlUi image source and its intrinsic pixel size.
    /// Register images before loading a document that uses them. Registering the
    /// same source and size is idempotent; resizing/removing is not supported.
    pub fn register_external_texture(&mut self, source: &str, size: [u32; 2]) -> Result<TextureId> {
        let source = input(source, false, "texture source")?;
        let [width, height] = checked_size(size, "texture size")?;
        let mut id = 0;
        status(unsafe {
            ffi::rr_register_external_texture(self.raw.as_ptr(), source, width, height, &mut id)
        })?;
        Ok(TextureId(id))
    }

    /// Load a hidden document from complete trusted RML. `source` is its virtual
    /// path (for relative assets); `rcss` is optional extra RCSS cascading after
    /// the document's styles. Pass `""` to use only the document's styles.
    pub fn load_document(&mut self, source: &str, rml: &str, rcss: &str) -> Result<DocumentId> {
        let source = input(source, false, "document source")?;
        let rml = input(rml, false, "document RML")?;
        let rcss = input(rcss, true, "document RCSS")?;
        let mut id = 0;
        let code = unsafe { ffi::rr_load_document(self.raw.as_ptr(), source, rml, rcss, &mut id) };
        self.changed(code)?;
        Ok(DocumentId(id))
    }

    /// Show without changing modal state of other documents or grabbing keyboard focus.
    pub fn show(&mut self, document: DocumentId) -> Result<()> {
        let code = unsafe { ffi::rr_set_document_visible(self.raw.as_ptr(), document.0, true) };
        self.changed(code)
    }

    pub fn hide(&mut self, document: DocumentId) -> Result<()> {
        let code = unsafe { ffi::rr_set_document_visible(self.raw.as_ptr(), document.0, false) };
        self.changed(code)
    }

    /// Invalidate the handle now; the next `update` releases the native document.
    pub fn close_document(&mut self, document: DocumentId) -> Result<()> {
        let code = unsafe { ffi::rr_close_document(self.raw.as_ptr(), document.0) };
        self.changed(code)
    }

    /// Replace the element's DOM children with literal text, never with parsed
    /// elements, entities, or data bindings. This updates labels, not form values.
    pub fn set_text(&mut self, doc: DocumentId, element: &str, text: &str) -> Result<()> {
        let element = input(element, false, "element ID")?;
        let text = input(text, true, "text")?;
        let code = unsafe { ffi::rr_set_text(self.raw.as_ptr(), doc.0, element, text) };
        self.changed(code)
    }

    /// Replace the element's DOM children with a trusted RML fragment.
    pub fn set_inner_rml(&mut self, doc: DocumentId, element: &str, rml: &str) -> Result<()> {
        let element = input(element, false, "element ID")?;
        let rml = input(rml, true, "inner RML")?;
        let code = unsafe { ffi::rr_set_inner_rml(self.raw.as_ptr(), doc.0, element, rml) };
        self.changed(code)
    }

    /// Serialize the current DOM children. This is not a sanitizer.
    pub fn inner_rml(&mut self, doc: DocumentId, element: &str) -> Result<String> {
        let element = input(element, false, "element ID")?;
        let mut text = MaybeUninit::uninit();
        status(unsafe { ffi::rr_inner_rml(self.raw.as_ptr(), doc.0, element, text.as_mut_ptr()) })?;
        // SAFETY: RR_OK initialized the view, valid until the next native mutation.
        copy_string(unsafe { text.assume_init().as_slice() })
    }

    /// Read the native form control's current value by literal element ID.
    /// No layout is required, including immediately after `process_pointer`.
    pub fn form_value(&mut self, doc: DocumentId, element: &str) -> Result<String> {
        let element = input(element, false, "element ID")?;
        let mut value = MaybeUninit::uninit();
        status(unsafe {
            ffi::rr_form_value(self.raw.as_ptr(), doc.0, element, value.as_mut_ptr())
        })?;
        // SAFETY: RR_OK initialized the view, valid until the next native mutation.
        copy_string(unsafe { value.assume_init().as_slice() })
    }

    /// Set a native form control's value and disabled state without replacing it.
    /// `select` values match option values exactly, and `input.range` values are
    /// finite numbers. Unchanged state does not invalidate layout. Disabling
    /// may move focus and closes an open select popup.
    pub fn set_form_control(
        &mut self,
        doc: DocumentId,
        element: &str,
        value: &str,
        disabled: bool,
    ) -> Result<()> {
        let element = input(element, false, "element ID")?;
        let value = input(value, true, "form value")?;
        let code =
            unsafe { ffi::rr_set_form_control(self.raw.as_ptr(), doc.0, element, value, disabled) };
        if code == ffi::NONE {
            return Ok(());
        }
        self.changed(code)
    }

    /// Set a trusted local RCSS property override.
    pub fn set_property(
        &mut self,
        doc: DocumentId,
        element: &str,
        name: &str,
        value: &str,
    ) -> Result<()> {
        let element = input(element, false, "element ID")?;
        let name = input(name, false, "property name")?;
        let value = input(value, false, "property value")?;
        let code = unsafe { ffi::rr_set_property(self.raw.as_ptr(), doc.0, element, name, value) };
        self.changed(code)
    }

    pub fn set_class(
        &mut self,
        doc: DocumentId,
        element: &str,
        name: &str,
        enabled: bool,
    ) -> Result<()> {
        let element = input(element, false, "element ID")?;
        let class = input(name, false, "class name")?;
        if name.chars().any(char::is_whitespace) {
            return Err(Error::InvalidInput("class name"));
        }
        let code = unsafe { ffi::rr_set_class(self.raw.as_ptr(), doc.0, element, class, enabled) };
        self.changed(code)
    }

    /// Scroll a laid-out vertical container to its end without changing its layout.
    /// Call after `update()` and before `render()`; the next render commits the scroll offset.
    pub fn scroll_to_bottom(&mut self, doc: DocumentId, element: &str) -> Result<()> {
        if matches!(self.layout, Layout::Dirty | Layout::PointerPending) {
            return Err(Error::UpdateRequired);
        }
        let element = input(element, false, "element ID")?;
        status(unsafe { ffi::rr_scroll_to_bottom(self.raw.as_ptr(), doc.0, element) })?;
        self.layout = Layout::Updated;
        Ok(())
    }

    /// Feed input against the last rendered layout, before document mutations
    /// and `update`/`render` for the next frame. Multiple events may be sent in
    /// order without another frame in between. Send `Leave` whenever a native
    /// window/modal blocks the view or the host loses the pointer; leave is
    /// allowed at any stage. This API never issues gameplay commands.
    pub fn process_pointer(&mut self, input: PointerInput) -> Result<PointerResponse> {
        use ffi::PointerCommand as Command;
        let (command, [x, y]) = match input {
            PointerInput::Move(position) => {
                if !position.into_iter().all(f32::is_finite) {
                    return Err(Error::InvalidInput("pointer position"));
                }
                if self.contains_pixel(position) {
                    (Command::Move, position)
                } else {
                    (Command::Leave, [0.0; 2])
                }
            }
            PointerInput::Leave => (Command::Leave, [0.0; 2]),
            PointerInput::PrimaryDown => (Command::PrimaryDown, [0.0; 2]),
            PointerInput::PrimaryUp => (Command::PrimaryUp, [0.0; 2]),
            PointerInput::Wheel(delta) => {
                if !delta
                    .into_iter()
                    .all(|d| (-32_768.0..=32_768.0).contains(&d))
                {
                    return Err(Error::InvalidInput("wheel delta"));
                }
                (Command::Wheel, delta)
            }
        };
        if command != Command::Leave && self.layout != Layout::PointerPending {
            self.require_rendered()?;
        }
        let mut response = MaybeUninit::uninit();
        unsafe {
            ffi::rr_process_pointer(self.raw.as_ptr(), command, x, y, response.as_mut_ptr());
        }
        // SAFETY: the native call always initializes the result. The copied
        // activation view is valid until the next mutation of this context.
        let response = unsafe { response.assume_init() };
        if response.processed {
            self.layout = match self.layout {
                Layout::Rendered | Layout::PointerPending => Layout::PointerPending,
                Layout::Dirty | Layout::Updated => Layout::Dirty,
            };
        }
        Ok(PointerResponse {
            consumed: response.consumed,
            activation: unsafe { copy_hit(response.activation) }?,
        })
    }

    /// Advance RmlUi (using its steady clock) and compute styles and layout.
    pub fn update(&mut self) -> Result<()> {
        self.layout = Layout::Dirty;
        status(unsafe { ffi::rr_update(self.raw.as_ptr()) })?;
        self.layout = Layout::Updated;
        Ok(())
    }

    /// Capture the last updated layout. Unsupported native effects fail the
    /// entire frame; no partially drawn frame is returned.
    pub fn render(&mut self) -> Result<Frame> {
        if matches!(self.layout, Layout::Dirty | Layout::PointerPending) {
            return Err(Error::UpdateRequired);
        }
        self.layout = Layout::Updated;
        let mut batch_count = 0;
        status(unsafe { ffi::rr_render(self.raw.as_ptr(), &mut batch_count) })?;
        let mut frame = Frame {
            dimensions: self.dimensions,
            batches: Vec::with_capacity(batch_count),
            textures: Vec::new(),
        };
        let mut seen = HashSet::new();
        for index in 0..batch_count {
            let mut batch = MaybeUninit::uninit();
            unsafe { ffi::rr_batch(self.raw.as_ptr(), index, batch.as_mut_ptr()) };
            // SAFETY: index is within the snapshot, and native views remain
            // valid until another update, render, or mutation on this context.
            let batch = unsafe { batch.assume_init() };
            let vertices =
                unsafe { slice::from_raw_parts(batch.vertices, batch.vertex_count) }.to_vec();
            let indices =
                unsafe { slice::from_raw_parts(batch.indices, batch.index_count) }.to_vec();
            let texture = (batch.texture != 0).then_some(TextureId(batch.texture));
            if let Some(id) = texture {
                if seen.insert(id) {
                    frame.textures.push(self.snapshot_texture(id)?);
                }
            }
            frame.batches.push(DrawBatch {
                clip: batch.clip,
                texture,
                vertices,
                indices,
            });
        }
        self.generated.retain(|id, _| seen.contains(id));
        self.layout = Layout::Rendered;
        Ok(frame)
    }

    /// Query the primary transformed border-box AABB, before viewport/scissor
    /// clipping. Returns `None` for a hidden or unprojectable element.
    pub fn element_box(&mut self, doc: DocumentId, element: &str) -> Result<Option<Rect>> {
        self.require_rendered()?;
        let element = input(element, false, "element ID")?;
        let mut rect = MaybeUninit::uninit();
        let code =
            unsafe { ffi::rr_element_box(self.raw.as_ptr(), doc.0, element, rect.as_mut_ptr()) };
        if code == ffi::NONE {
            return Ok(None);
        }
        status(code)?;
        Ok(Some(unsafe { rect.assume_init() }))
    }

    /// Native RmlUi hit testing on the last rendered layout, in context pixels.
    /// The host decides whether to dispatch gameplay or to change the view.
    pub fn hit_test(&mut self, position: [f32; 2]) -> Result<Option<Hit>> {
        self.require_rendered()?;
        let [x, y] = position;
        if !x.is_finite() || !y.is_finite() {
            return Err(Error::InvalidInput("hit position"));
        }
        if !self.contains_pixel(position) {
            return Ok(None);
        }
        let mut hit = MaybeUninit::uninit();
        let code = unsafe { ffi::rr_hit_test(self.raw.as_ptr(), x, y, hit.as_mut_ptr()) };
        if code == ffi::NONE {
            return Ok(None);
        }
        status(code)?;
        // SAFETY: on RR_OK the result points to a live ID until the next native mutation.
        unsafe { copy_hit(hit.assume_init()) }
    }

    fn contains_pixel(&self, [x, y]: [f32; 2]) -> bool {
        (0.0..self.dimensions[0] as f32).contains(&x)
            && (0.0..self.dimensions[1] as f32).contains(&y)
    }

    fn changed(&mut self, code: ffi::Status) -> Result<()> {
        status(code)?;
        self.layout = Layout::Dirty;
        Ok(())
    }

    fn require_rendered(&self) -> Result<()> {
        // RmlUi 6.2 refreshes its native transform state during Render, not Update.
        match self.layout {
            Layout::Dirty | Layout::PointerPending => Err(Error::UpdateRequired),
            Layout::Updated => Err(Error::RenderRequired),
            Layout::Rendered => Ok(()),
        }
    }

    fn snapshot_texture(&mut self, id: TextureId) -> Result<Texture> {
        let mut raw = MaybeUninit::uninit();
        status(unsafe { ffi::rr_texture(self.raw.as_ptr(), id.0, raw.as_mut_ptr()) })?;
        let raw = unsafe { raw.assume_init() };
        let data = if raw.source.len != 0 {
            TextureData::External {
                source: copy_string(unsafe { raw.source.as_slice() })?,
            }
        } else {
            // IDs are unique and immutable; consecutive frames share pixel storage.
            let rgba = self
                .generated
                .entry(id)
                .or_insert_with(|| Arc::from(unsafe { raw.rgba.as_slice() }));
            TextureData::Generated {
                rgba: Arc::clone(rgba),
            }
        };
        Ok(Texture {
            id,
            size: raw.size,
            data,
        })
    }
}

impl Drop for Context {
    fn drop(&mut self) {
        // SAFETY: the context is unique and the singleton guard still held.
        unsafe { ffi::rr_destroy(self.raw.as_ptr()) };
    }
}

fn checked_size([w, h]: [u32; 2], label: &'static str) -> Result<[i32; 2]> {
    // Stay in a practical framebuffer range, well away from RmlUi's float/int
    // conversion limits when layout and scissor arithmetic add offsets.
    const MAX_SIZE: u32 = 32_768;
    if !(1..=MAX_SIZE).contains(&w) || !(1..=MAX_SIZE).contains(&h) {
        Err(Error::InvalidInput(label))
    } else {
        Ok([w as i32, h as i32])
    }
}

fn check_dp_ratio(ratio: f32) -> Result<()> {
    if (1.0 / 64.0..=64.0).contains(&ratio) {
        Ok(())
    } else {
        Err(Error::InvalidInput("dp ratio"))
    }
}

fn check_input(bytes: &[u8], allow_empty: bool, label: &'static str) -> Result<()> {
    if (!allow_empty && bytes.is_empty()) || bytes.contains(&0) {
        Err(Error::InvalidInput(label))
    } else {
        Ok(())
    }
}

fn input(text: &str, allow_empty: bool, label: &'static str) -> Result<ffi::Bytes> {
    check_input(text.as_bytes(), allow_empty, label)?;
    Ok(ffi::Bytes::new(text.as_bytes()))
}

// The underlying native ID bytes must remain valid while this function copies them.
unsafe fn copy_hit(hit: ffi::Hit) -> Result<Option<Hit>> {
    if hit.document == 0 {
        return Ok(None);
    }
    let element_id = if hit.element_id.len == 0 {
        None
    } else {
        Some(copy_string(unsafe { hit.element_id.as_slice() })?)
    };
    Ok(Some(Hit {
        document: DocumentId(hit.document),
        element_id,
    }))
}

fn copy_string(bytes: &[u8]) -> Result<String> {
    str::from_utf8(bytes)
        .map(str::to_owned)
        .map_err(|_| Error::NativeFailure)
}

fn status(code: ffi::Status) -> Result<()> {
    Err(match code {
        ffi::OK => return Ok(()),
        ffi::FONT_LOAD_FAILED => Error::FontLoadFailed,
        ffi::DOCUMENT_LOAD_FAILED => Error::DocumentLoadFailed,
        ffi::STYLESHEET_LOAD_FAILED => Error::StylesheetLoadFailed,
        ffi::DOCUMENT_NOT_FOUND => Error::DocumentNotFound,
        ffi::ELEMENT_NOT_FOUND => Error::ElementNotFound,
        ffi::NOT_FORM_CONTROL => Error::NotFormControl,
        ffi::INVALID_FORM_VALUE => Error::InvalidInput("form value"),
        ffi::INVALID_PROPERTY => Error::InvalidProperty,
        ffi::TEXTURE_SIZE_CONFLICT => Error::TextureSizeConflict,
        ffi::CLIP_MASK => Error::UnsupportedRenderFeature(RenderFeature::ClipMask),
        ffi::LAYERS => Error::UnsupportedRenderFeature(RenderFeature::Layers),
        ffi::SHADER => Error::UnsupportedRenderFeature(RenderFeature::Shader),
        ffi::PERSPECTIVE => Error::UnsupportedRenderFeature(RenderFeature::Perspective),
        _ => Error::NativeFailure,
    })
}
