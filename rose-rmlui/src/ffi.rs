use crate::{ClipRect, Rect, Vertex};

pub(crate) type Status = i32;
pub(crate) const OK: Status = 0;
pub(crate) const NONE: Status = 1;
pub(crate) const FONT_LOAD_FAILED: Status = 2;
pub(crate) const DOCUMENT_LOAD_FAILED: Status = 3;
pub(crate) const STYLESHEET_LOAD_FAILED: Status = 4;
pub(crate) const DOCUMENT_NOT_FOUND: Status = 5;
pub(crate) const ELEMENT_NOT_FOUND: Status = 6;
pub(crate) const INVALID_PROPERTY: Status = 7;
pub(crate) const TEXTURE_SIZE_CONFLICT: Status = 8;
pub(crate) const CLIP_MASK: Status = 9;
pub(crate) const LAYERS: Status = 10;
pub(crate) const SHADER: Status = 11;
pub(crate) const PERSPECTIVE: Status = 12;
pub(crate) const NOT_FORM_CONTROL: Status = 14;
pub(crate) const INVALID_FORM_VALUE: Status = 15;

#[repr(C)]
pub(crate) struct Bridge {
    _opaque: [u8; 0],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct Bytes {
    data: *const u8,
    pub(crate) len: usize,
}

impl Bytes {
    pub(crate) fn new(bytes: &[u8]) -> Self {
        Self {
            data: bytes.as_ptr(),
            len: bytes.len(),
        }
    }

    /// The caller must keep the original backing storage live and immutable.
    pub(crate) unsafe fn as_slice(&self) -> &[u8] {
        if self.len == 0 {
            &[]
        } else {
            unsafe { std::slice::from_raw_parts(self.data, self.len) }
        }
    }
}

#[repr(C)]
pub(crate) struct Batch {
    pub(crate) clip: ClipRect,
    pub(crate) texture: usize,
    pub(crate) vertices: *const Vertex,
    pub(crate) vertex_count: usize,
    pub(crate) indices: *const u32,
    pub(crate) index_count: usize,
}

#[repr(C)]
pub(crate) struct Texture {
    pub(crate) size: [u32; 2],
    pub(crate) rgba: Bytes,
    pub(crate) source: Bytes,
}

#[repr(C)]
pub(crate) struct Hit {
    pub(crate) document: u64,
    pub(crate) element_id: Bytes,
}

#[repr(u8)]
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum PointerCommand {
    Move,
    Leave,
    PrimaryDown,
    PrimaryUp,
    Wheel,
}

#[repr(C)]
pub(crate) struct PointerResult {
    pub(crate) processed: bool,
    pub(crate) consumed: bool,
    pub(crate) activation: Hit,
}

unsafe extern "C" {
    pub(crate) fn rr_create(width: i32, height: i32, dp_ratio: f32) -> *mut Bridge;
    pub(crate) fn rr_destroy(bridge: *mut Bridge);
    pub(crate) fn rr_set_dimensions(bridge: *mut Bridge, width: i32, height: i32);
    pub(crate) fn rr_set_dp_ratio(bridge: *mut Bridge, dp_ratio: f32);
    pub(crate) fn rr_load_font_path(bridge: *mut Bridge, path: Bytes, fallback: bool) -> Status;
    pub(crate) fn rr_load_font_memory(
        bridge: *mut Bridge,
        data: Bytes,
        family: Bytes,
        italic: bool,
        weight: u16,
        fallback: bool,
    ) -> Status;
    pub(crate) fn rr_register_external_texture(
        bridge: *mut Bridge,
        source: Bytes,
        width: i32,
        height: i32,
        id: *mut usize,
    ) -> Status;
    pub(crate) fn rr_load_document(
        bridge: *mut Bridge,
        source: Bytes,
        rml: Bytes,
        rcss: Bytes,
        id: *mut u64,
    ) -> Status;
    pub(crate) fn rr_set_document_visible(bridge: *mut Bridge, id: u64, visible: bool) -> Status;
    pub(crate) fn rr_close_document(bridge: *mut Bridge, id: u64) -> Status;
    pub(crate) fn rr_set_text(bridge: *mut Bridge, id: u64, element: Bytes, text: Bytes) -> Status;
    pub(crate) fn rr_set_inner_rml(
        bridge: *mut Bridge,
        id: u64,
        element: Bytes,
        rml: Bytes,
    ) -> Status;
    pub(crate) fn rr_inner_rml(
        bridge: *mut Bridge,
        id: u64,
        element: Bytes,
        rml: *mut Bytes,
    ) -> Status;
    pub(crate) fn rr_form_value(
        bridge: *mut Bridge,
        id: u64,
        element: Bytes,
        value: *mut Bytes,
    ) -> Status;
    pub(crate) fn rr_set_form_control(
        bridge: *mut Bridge,
        id: u64,
        element: Bytes,
        value: Bytes,
        disabled: bool,
    ) -> Status;
    pub(crate) fn rr_set_property(
        bridge: *mut Bridge,
        id: u64,
        element: Bytes,
        name: Bytes,
        value: Bytes,
    ) -> Status;
    pub(crate) fn rr_set_class(
        bridge: *mut Bridge,
        id: u64,
        element: Bytes,
        name: Bytes,
        enabled: bool,
    ) -> Status;
    pub(crate) fn rr_scroll_to_bottom(bridge: *mut Bridge, id: u64, element: Bytes) -> Status;
    pub(crate) fn rr_element_box(
        bridge: *mut Bridge,
        id: u64,
        element: Bytes,
        rect: *mut Rect,
    ) -> Status;
    pub(crate) fn rr_hit_test(bridge: *mut Bridge, x: f32, y: f32, hit: *mut Hit) -> Status;
    pub(crate) fn rr_process_pointer(
        bridge: *mut Bridge,
        command: PointerCommand,
        x: f32,
        y: f32,
        out: *mut PointerResult,
    );
    pub(crate) fn rr_update(bridge: *mut Bridge) -> Status;
    pub(crate) fn rr_render(bridge: *mut Bridge, batch_count: *mut usize) -> Status;
    pub(crate) fn rr_batch(bridge: *const Bridge, index: usize, batch: *mut Batch);
    pub(crate) fn rr_texture(bridge: *const Bridge, id: usize, texture: *mut Texture) -> Status;
}
