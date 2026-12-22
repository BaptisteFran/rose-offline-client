#pragma once

#include <cstddef>
#include <cstdint>

// Private C ABI. Keep these plain data layouts in sync with src/ffi.rs.
struct RrBridge;

struct RrBytes {
    const std::uint8_t* data;
    std::size_t len;
};

struct RrVertex {
    float position[2];
    float uv[2];
    std::uint8_t rgba[4];
};

struct RrClipRect {
    std::uint32_t min[2];
    std::uint32_t max[2];
};

struct RrBatch {
    RrClipRect clip;
    std::uintptr_t texture;
    const RrVertex* vertices;
    std::size_t vertex_count;
    const std::uint32_t* indices;
    std::size_t index_count;
};

struct RrTexture {
    std::uint32_t size[2];
    RrBytes rgba;
    RrBytes source;
};

struct RrRect {
    float min[2];
    float max[2];
};

struct RrHit {
    std::uint64_t document;
    RrBytes element_id;
};

enum class RrPointerCommand : std::uint8_t { Move, Leave, PrimaryDown, PrimaryUp, Wheel };

struct RrPointerResult {
    bool processed;
    bool consumed;
    RrHit activation;
};

enum RrStatus : std::int32_t {
    RR_OK = 0,
    RR_NONE = 1,
    RR_FONT_LOAD_FAILED = 2,
    RR_DOCUMENT_LOAD_FAILED = 3,
    RR_STYLESHEET_LOAD_FAILED = 4,
    RR_DOCUMENT_NOT_FOUND = 5,
    RR_ELEMENT_NOT_FOUND = 6,
    RR_INVALID_PROPERTY = 7,
    RR_TEXTURE_SIZE_CONFLICT = 8,
    RR_CLIP_MASK = 9,
    RR_LAYERS = 10,
    RR_SHADER = 11,
    RR_PERSPECTIVE = 12,
    RR_NATIVE_FAILURE = 13,
    RR_NOT_FORM_CONTROL = 14,
    RR_INVALID_FORM_VALUE = 15,
};

extern "C" {
RrBridge* rr_create(std::int32_t width, std::int32_t height, float dp_ratio) noexcept;
void rr_destroy(RrBridge* bridge) noexcept;
void rr_set_dimensions(RrBridge* bridge, std::int32_t width, std::int32_t height) noexcept;
void rr_set_dp_ratio(RrBridge* bridge, float dp_ratio) noexcept;
RrStatus rr_load_font_path(RrBridge* bridge, RrBytes path, bool fallback) noexcept;
RrStatus rr_load_font_memory(RrBridge* bridge, RrBytes bytes, RrBytes family, bool italic, std::uint16_t weight, bool fallback) noexcept;
RrStatus rr_register_external_texture(RrBridge* bridge, RrBytes source, std::int32_t width, std::int32_t height, std::uintptr_t* id) noexcept;
RrStatus rr_load_document(RrBridge* bridge, RrBytes source, RrBytes rml, RrBytes rcss, std::uint64_t* id) noexcept;
RrStatus rr_set_document_visible(RrBridge* bridge, std::uint64_t id, bool visible) noexcept;
RrStatus rr_close_document(RrBridge* bridge, std::uint64_t id) noexcept;
RrStatus rr_set_text(RrBridge* bridge, std::uint64_t id, RrBytes element, RrBytes text) noexcept;
RrStatus rr_set_inner_rml(RrBridge* bridge, std::uint64_t id, RrBytes element, RrBytes rml) noexcept;
RrStatus rr_inner_rml(RrBridge* bridge, std::uint64_t id, RrBytes element, RrBytes* rml) noexcept;
RrStatus rr_form_value(RrBridge* bridge, std::uint64_t id, RrBytes element, RrBytes* value) noexcept;
RrStatus rr_set_form_control(RrBridge* bridge, std::uint64_t id, RrBytes element, RrBytes value, bool disabled) noexcept;
RrStatus rr_set_property(RrBridge* bridge, std::uint64_t id, RrBytes element, RrBytes name, RrBytes value) noexcept;
RrStatus rr_set_class(RrBridge* bridge, std::uint64_t id, RrBytes element, RrBytes name, bool enabled) noexcept;
RrStatus rr_scroll_to_bottom(RrBridge* bridge, std::uint64_t id, RrBytes element) noexcept;
RrStatus rr_element_box(RrBridge* bridge, std::uint64_t id, RrBytes element, RrRect* rect) noexcept;
RrStatus rr_hit_test(RrBridge* bridge, float x, float y, RrHit* hit) noexcept;
void rr_process_pointer(RrBridge* bridge, RrPointerCommand command, float x, float y, RrPointerResult* out) noexcept;
RrStatus rr_update(RrBridge* bridge) noexcept;
RrStatus rr_render(RrBridge* bridge, std::size_t* batch_count) noexcept;
void rr_batch(const RrBridge* bridge, std::size_t index, RrBatch* batch) noexcept;
RrStatus rr_texture(const RrBridge* bridge, std::uintptr_t id, RrTexture* texture) noexcept;
}
