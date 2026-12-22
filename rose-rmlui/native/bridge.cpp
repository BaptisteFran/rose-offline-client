#include "bridge.h"

#include <RmlUi/Core.h>
#include <RmlUi/Core/StreamMemory.h>

#include <algorithm>
#include <cmath>
#include <cstdlib>
#include <memory>
#include <unordered_map>
#include <utility>
#include <vector>

namespace {

Rml::String string_from(RrBytes bytes) {
    return bytes.len ? Rml::String(reinterpret_cast<const char*>(bytes.data), bytes.len) : Rml::String{};
}

RrBytes string_view(const Rml::String& string) {
    return {reinterpret_cast<const std::uint8_t*>(string.data()), string.size()};
}

RrStatus set_form_value(Rml::ElementFormControl& control, const Rml::String& value) {
    if (control.GetTagName() == "input" && control.GetAttribute<Rml::String>("type", "") == "range") {
        char* end = nullptr;
        const float target = std::strtof(value.c_str(), &end);
        if (end == value.c_str() || *end != '\0' || !std::isfinite(target))
            return RR_INVALID_FORM_VALUE;

        // Use the numeric attribute RmlUi keeps in sync, not GetValue's rounded text.
        const float min = control.GetAttribute("min", 0.f);
        const float max = control.GetAttribute("max", 100.f);
        const float step = control.GetAttribute("step", 1.f);
        const float increment = step == 0.f ? 1.f : step;
        const auto snap_and_clamp = [=](float number) {
            const float stepped = min + Rml::Math::Round((number - min) / increment) * increment;
            return Rml::Math::Clamp(stepped, std::min(min, max), std::max(min, max));
        };
        // 6.2 writes its clamped result back to the attribute, which may snap
        // once more if the upper bound is not on a step.
        const float effective = snap_and_clamp(snap_and_clamp(target));
        if (!std::isfinite(effective))
            return RR_INVALID_FORM_VALUE;
        const float current = control.GetAttribute("value", 0.f);
        if (target == current || effective == current)
            return RR_NONE;
        control.SetAttribute("value", target);
        return RR_OK;
    }
    if (control.GetValue() == value)
        return RR_NONE;

    if (auto* select = rmlui_dynamic_cast<Rml::ElementFormControlSelect*>(&control)) {
        // Select a real option. The raw SetValue path can notify twice and
        // RmlUi can interpret an unmatched value as fallback markup.
        for (int i = 0, count = select->GetNumOptions(); i < count; ++i) {
            if (select->GetOption(i)->GetAttribute<Rml::String>("value", "") == value) {
                select->SetSelection(i);
                return RR_OK;
            }
        }
        return RR_INVALID_FORM_VALUE;
    }
    control.SetValue(value);
    return RR_OK;
}

// Rust serializes the process-global RmlUi runtime. Never reuse IDs, even
// across a shutdown/restart: the host may still own old frame snapshots.
std::uint64_t next_document_id = 1;
constexpr Rml::TextureHandle layer_texture = 1;
Rml::TextureHandle next_texture_id = 2;

struct Geometry {
    // RmlUi retains these immutable spans until ReleaseGeometry.
    Rml::Span<const Rml::Vertex> vertices;
    Rml::Span<const int> indices;
};

struct Batch {
    RrClipRect clip;
    Rml::TextureHandle texture;
    std::size_t vertex_start, vertex_count;
    std::size_t index_start, index_count;
};

struct Texture {
    Rml::Vector2i dimensions;
    Rml::String source;
    std::vector<std::uint8_t> pixels;
};

class SnapshotRenderer final : public Rml::RenderInterface {
public:
    void begin_frame(Rml::Vector2i dimensions) {
        for (const auto id : deferred_releases)
            textures.erase(id);
        deferred_releases.clear();
        capturing = true;
        vertices.clear();
        indices.clear();
        batches.clear();
        viewport = dimensions;
        scissor_enabled = false;
        clip_mask_enabled = false;
        transform = Rml::Matrix4f::Identity();
        failure = RR_OK;
    }

    void end_frame() { capturing = false; }

    void fail(RrStatus reason) {
        if (failure == RR_OK)
            failure = reason;
    }

    Rml::CompiledGeometryHandle CompileGeometry(Rml::Span<const Rml::Vertex> v, Rml::Span<const int> i) override {
        if (i.size() % 3 != 0 || std::any_of(i.begin(), i.end(), [v](int index) {
                return index < 0 || static_cast<std::size_t>(index) >= v.size();
            })) {
            fail(RR_NATIVE_FAILURE);
            return 0;
        }
        return reinterpret_cast<Rml::CompiledGeometryHandle>(new Geometry{v, i});
    }

    void ReleaseGeometry(Rml::CompiledGeometryHandle geometry) override {
        delete reinterpret_cast<Geometry*>(geometry);
    }

    void RenderGeometry(Rml::CompiledGeometryHandle handle, Rml::Vector2f translation, Rml::TextureHandle texture) override {
        if (failure != RR_OK)
            return;

        const auto clamp = [](int coordinate, int edge) { return std::clamp(coordinate, 0, edge); };
        const int left = scissor_enabled ? clamp(scissor.Left(), viewport.x) : 0;
        const int top = scissor_enabled ? clamp(scissor.Top(), viewport.y) : 0;
        const int right = scissor_enabled ? clamp(scissor.Right(), viewport.x) : viewport.x;
        const int bottom = scissor_enabled ? clamp(scissor.Bottom(), viewport.y) : viewport.y;
        const auto& geometry = *reinterpret_cast<const Geometry*>(handle);
        if (left >= right || top >= bottom || geometry.indices.empty())
            return;
        if (texture == layer_texture) {
            fail(RR_LAYERS);
            return;
        }
        if (clip_mask_enabled) {
            fail(RR_CLIP_MASK);
            return;
        }

        // The host interpolates UVs/colors affinely. A varying homogeneous w
        // cannot be represented by an ordinary egui mesh on the z=0 plane.
        const auto w_row = std::as_const(transform).GetRow(3);
        if (w_row[0] != 0.f || w_row[1] != 0.f || !std::isfinite(w_row[3]) || w_row[3] <= 0.f) {
            fail(RR_PERSPECTIVE);
            return;
        }
        const Batch batch{
            {{static_cast<std::uint32_t>(left), static_cast<std::uint32_t>(top)},
             {static_cast<std::uint32_t>(right), static_cast<std::uint32_t>(bottom)}},
            texture, vertices.size(), geometry.vertices.size(), indices.size(), geometry.indices.size(),
        };
        for (const auto& vertex : geometry.vertices) {
            const auto translated = vertex.position + translation;
            const auto transformed = transform * Rml::Vector4f(translated.x, translated.y, 0.f, 1.f);
            const float x = transformed.x / transformed.w;
            const float y = transformed.y / transformed.w;
            const auto uv = vertex.tex_coord;
            if (!std::isfinite(x) || !std::isfinite(y) || !std::isfinite(uv.x) || !std::isfinite(uv.y)) {
                fail(RR_NATIVE_FAILURE);
                return;
            }
            const auto color = vertex.colour;
            vertices.push_back({{x, y}, {uv.x, uv.y}, {color.red, color.green, color.blue, color.alpha}});
        }
        indices.insert(indices.end(), geometry.indices.begin(), geometry.indices.end());
        batches.push_back(batch);
    }

    void EnableScissorRegion(bool enable) override { scissor_enabled = enable; }
    void SetScissorRegion(Rml::Rectanglei region) override { scissor = region; }
    void EnableClipMask(bool enable) override { clip_mask_enabled = enable; }
    void SetTransform(const Rml::Matrix4f* matrix) override {
        transform = matrix ? *matrix : Rml::Matrix4f::Identity();
    }

    Rml::LayerHandle PushLayer() override {
        fail(RR_LAYERS);
        return 0;
    }
    Rml::TextureHandle SaveLayerAsTexture() override {
        // Box shadows can cache the result of this callback. Keep rejecting
        // any frame using it, not just the first frame that creates it.
        fail(RR_LAYERS);
        return layer_texture;
    }
    Rml::CompiledFilterHandle CompileFilter(const Rml::String&, const Rml::Dictionary&) override { return 1; }
    Rml::CompiledShaderHandle CompileShader(const Rml::String&, const Rml::Dictionary&) override { return 1; }
    void RenderShader(Rml::CompiledShaderHandle, Rml::CompiledGeometryHandle, Rml::Vector2f, Rml::TextureHandle) override {
        fail(RR_SHADER);
    }

    RrStatus register_external(Rml::String source, Rml::Vector2i dimensions, std::uintptr_t& id) {
        if (auto it = external.find(source); it != external.end()) {
            if (textures.at(it->second).dimensions != dimensions)
                return RR_TEXTURE_SIZE_CONFLICT;
            id = it->second;
            return RR_OK;
        }
        if (!next_texture_id)
            return RR_NATIVE_FAILURE;
        id = next_texture_id++;
        external.emplace(source, id);
        textures.emplace(id, Texture{dimensions, std::move(source), {}});
        return RR_OK;
    }

    Rml::TextureHandle LoadTexture(Rml::Vector2i& dimensions, const Rml::String& source) override {
        const auto it = external.find(source);
        if (it == external.end())
            return 0;
        dimensions = textures.at(it->second).dimensions;
        return it->second;
    }

    Rml::TextureHandle GenerateTexture(Rml::Span<const Rml::byte> source, Rml::Vector2i dimensions) override {
        if (dimensions.x <= 0 || dimensions.y <= 0 || !next_texture_id ||
            std::uint64_t(dimensions.x) * std::uint64_t(dimensions.y) * 4 != source.size()) {
            fail(RR_NATIVE_FAILURE);
            return 0;
        }
        const auto id = next_texture_id++;
        textures.emplace(id, Texture{dimensions, {}, {source.begin(), source.end()}});
        return id;
    }

    void ReleaseTexture(Rml::TextureHandle texture) override {
        const auto it = textures.find(texture);
        if (it != textures.end() && it->second.source.empty()) {
            // A draw earlier in this capture may still reference the texture.
            if (capturing)
                deferred_releases.push_back(texture);
            else
                textures.erase(it);
        }
    }

    void view_batch(std::size_t index, RrBatch& out) const {
        const Batch& batch = batches[index];
        out = {batch.clip, batch.texture, vertices.data() + batch.vertex_start, batch.vertex_count,
               indices.data() + batch.index_start, batch.index_count};
    }

    RrStatus view_texture(std::uintptr_t id, RrTexture& out) const {
        const auto it = textures.find(id);
        if (it == textures.end())
            return RR_NATIVE_FAILURE;
        const auto& texture = it->second;
        out = {{static_cast<std::uint32_t>(texture.dimensions.x), static_cast<std::uint32_t>(texture.dimensions.y)},
               {texture.pixels.data(), texture.pixels.size()}, string_view(texture.source)};
        return RR_OK;
    }

    RrStatus failure = RR_OK;
    std::vector<Batch> batches;

private:
    std::vector<RrVertex> vertices;
    std::vector<std::uint32_t> indices;
    std::unordered_map<Rml::TextureHandle, Texture> textures;
    std::unordered_map<Rml::String, Rml::TextureHandle> external;
    std::vector<Rml::TextureHandle> deferred_releases;
    Rml::Vector2i viewport;
    Rml::Rectanglei scissor;
    Rml::Matrix4f transform = Rml::Matrix4f::Identity();
    bool scissor_enabled = false;
    bool clip_mask_enabled = false;
    bool capturing = false;
};

} // namespace

struct RrBridge final : Rml::EventListener {
    ~RrBridge() override {
        if (context)
            context->RemoveEventListener("click", this);
        // Release all documents and renderer handles before destroying the
        // interface or the buffers borrowed by the FreeType font engine.
        if (initialized)
            Rml::Shutdown();
    }

    template <class F>
    RrStatus with_element(std::uint64_t document, RrBytes id, F&& f) {
        const auto it = documents.find(document);
        if (it == documents.end())
            return RR_DOCUMENT_NOT_FOUND;
        // Unlike Element::GetElementById, this looks up literal IDs only
        // (no #parent/#document aliases that could escape the document).
        auto* element = Rml::ElementUtilities::GetElementById(it->second, string_from(id));
        if (!element)
            return RR_ELEMENT_NOT_FOUND;
        return f(*it->second, *element);
    }

    template <class F>
    RrStatus with_form_control(std::uint64_t document, RrBytes id, F&& f) {
        return with_element(document, id, [&f](Rml::ElementDocument&, Rml::Element& node) {
            auto* control = rmlui_dynamic_cast<Rml::ElementFormControl*>(&node);
            return control ? f(*control) : RR_NOT_FORM_CONTROL;
        });
    }

    RrHit identify_target(const Rml::Element* node) const {
        const auto* owner = node ? node->GetOwnerDocument() : nullptr;
        if (!owner)
            return {};
        for (const auto& [id, document] : documents) {
            if (document != owner)
                continue;
            for (; node && node->GetOwnerDocument() == owner; node = node->GetParentNode()) {
                if (!node->GetId().empty())
                    return {id, string_view(node->GetId())};
            }
            return {id, {}};
        }
        return {};
    }

    void ProcessEvent(Rml::Event& event) override {
        if (!collecting_activation || activation_document || event.GetId() != Rml::EventId::Click ||
            event.GetParameter("button", -1) != 0)
            return;
        const auto* target = event.GetTargetElement();
        if (!target || !target->IsVisible(true))
            return;
        const auto hit = identify_target(target);
        if (hit.document) {
            // Dispatch can still modify the DOM; don't retain an element or a view into it.
            activation_document = hit.document;
            activation_element = string_from(hit.element_id);
        }
    }

    bool leave_pointer() {
        if (!std::exchange(pointer_inside, false))
            return false;
        context->ProcessMouseLeave();
        if (std::exchange(primary_pressed, false)) {
            // RmlUi's leave alone doesn't clear :active or finish the press.
            // Release with no hovered element, so it cannot produce a click.
            context->ProcessMouseButtonUp(0, 0);
            // In the drag path, RmlUi can re-enable hover during button-up.
            context->ProcessMouseLeave();
        }
        return true;
    }

    SnapshotRenderer renderer;
    std::unordered_map<std::uint64_t, Rml::ElementDocument*> documents;
    std::vector<std::vector<Rml::byte>> fonts;
    Rml::String scratch;
    Rml::Context* context = nullptr;
    Rml::Vector2i pointer_position{};
    bool pointer_inside = false;
    bool primary_pressed = false;
    bool collecting_activation = false;
    std::uint64_t activation_document = 0;
    Rml::String activation_element;
    bool initialized = false;
};

RrBridge* rr_create(std::int32_t width, std::int32_t height, float dp_ratio) noexcept {
    auto bridge = std::make_unique<RrBridge>();
    if (!Rml::Initialise())
        return nullptr;
    bridge->initialized = true;
    bridge->context = Rml::CreateContext("rose-rmlui", {width, height}, &bridge->renderer);
    if (!bridge->context)
        return nullptr;
    bridge->context->SetDensityIndependentPixelRatio(dp_ratio);
    bridge->context->AddEventListener("click", bridge.get());
    return bridge.release();
}

void rr_destroy(RrBridge* bridge) noexcept { delete bridge; }

void rr_set_dimensions(RrBridge* bridge, std::int32_t width, std::int32_t height) noexcept {
    bridge->leave_pointer();
    bridge->context->SetDimensions({width, height});
}

void rr_set_dp_ratio(RrBridge* bridge, float dp_ratio) noexcept {
    bridge->context->SetDensityIndependentPixelRatio(dp_ratio);
}

RrStatus rr_load_font_path(RrBridge*, RrBytes path, bool fallback) noexcept {
    return Rml::LoadFontFace(string_from(path), fallback) ? RR_OK : RR_FONT_LOAD_FAILED;
}

RrStatus rr_load_font_memory(RrBridge* bridge, RrBytes bytes, RrBytes family, bool italic, std::uint16_t weight, bool fallback) noexcept {
    const auto& buffer = bridge->fonts.emplace_back(bytes.data, bytes.data + bytes.len);
    const auto style = italic ? Rml::Style::FontStyle::Italic : Rml::Style::FontStyle::Normal;
    const bool loaded = Rml::LoadFontFace({buffer.data(), buffer.size()}, string_from(family), style,
        static_cast<Rml::Style::FontWeight>(weight), fallback);
    return loaded ? RR_OK : RR_FONT_LOAD_FAILED;
}

RrStatus rr_register_external_texture(RrBridge* bridge, RrBytes source, std::int32_t width, std::int32_t height, std::uintptr_t* id) noexcept {
    return bridge->renderer.register_external(string_from(source), {width, height}, *id);
}

RrStatus rr_load_document(RrBridge* bridge, RrBytes source, RrBytes rml, RrBytes rcss, std::uint64_t* id) noexcept {
    if (!next_document_id)
        return RR_NATIVE_FAILURE;
    const auto source_url = string_from(source);
    Rml::SharedPtr<Rml::StyleSheetContainer> extra_sheet;
    if (rcss.len) {
        Rml::StreamMemory stream(rcss.data, rcss.len);
        stream.SetSourceURL(source_url);
        extra_sheet = Rml::Factory::InstanceStyleSheetStream(&stream);
        if (!extra_sheet)
            return RR_STYLESHEET_LOAD_FAILED;
    }
    auto* document = bridge->context->LoadDocumentFromMemory(string_from(rml), source_url);
    if (!document)
        return RR_DOCUMENT_LOAD_FAILED;
    if (extra_sheet) {
        if (const auto* sheet = document->GetStyleSheetContainer())
            extra_sheet = sheet->CombineStyleSheetContainer(*extra_sheet);
        document->SetStyleSheetContainer(std::move(extra_sheet));
    }
    document->Hide();
    *id = next_document_id++;
    bridge->documents.emplace(*id, document);
    return RR_OK;
}

RrStatus rr_set_document_visible(RrBridge* bridge, std::uint64_t id, bool visible) noexcept {
    const auto it = bridge->documents.find(id);
    if (it == bridge->documents.end())
        return RR_DOCUMENT_NOT_FOUND;
    if (visible)
        it->second->Show(Rml::ModalFlag::None, Rml::FocusFlag::None);
    else
        it->second->Hide();
    return RR_OK;
}

RrStatus rr_close_document(RrBridge* bridge, std::uint64_t id) noexcept {
    const auto it = bridge->documents.find(id);
    if (it == bridge->documents.end())
        return RR_DOCUMENT_NOT_FOUND;
    it->second->Close();
    bridge->documents.erase(it);
    return RR_OK;
}

RrStatus rr_set_text(RrBridge* bridge, std::uint64_t id, RrBytes element, RrBytes text) noexcept {
    return bridge->with_element(id, element, [text](Rml::ElementDocument& document, Rml::Element& node) {
        // Bypass the RML parser entirely, including entity and binding syntax.
        auto child = text.len ? document.CreateTextNode(string_from(text)) : Rml::ElementPtr{};
        if (text.len && !child)
            return RR_NATIVE_FAILURE;
        node.SetInnerRML("");
        if (child)
            node.AppendChild(std::move(child));
        return RR_OK;
    });
}

RrStatus rr_set_inner_rml(RrBridge* bridge, std::uint64_t id, RrBytes element, RrBytes rml) noexcept {
    return bridge->with_element(id, element, [rml](Rml::ElementDocument&, Rml::Element& node) {
        node.SetInnerRML(string_from(rml));
        return RR_OK;
    });
}

RrStatus rr_inner_rml(RrBridge* bridge, std::uint64_t id, RrBytes element, RrBytes* rml) noexcept {
    return bridge->with_element(id, element, [bridge, rml](Rml::ElementDocument&, Rml::Element& node) {
        bridge->scratch = node.GetInnerRML();
        *rml = string_view(bridge->scratch);
        return RR_OK;
    });
}

RrStatus rr_form_value(RrBridge* bridge, std::uint64_t id, RrBytes element, RrBytes* value) noexcept {
    return bridge->with_form_control(id, element, [bridge, value](Rml::ElementFormControl& control) {
        bridge->scratch = control.GetValue();
        *value = string_view(bridge->scratch);
        return RR_OK;
    });
}

RrStatus rr_set_form_control(RrBridge* bridge, std::uint64_t id, RrBytes element, RrBytes value, bool disabled) noexcept {
    return bridge->with_form_control(id, element, [value, disabled](Rml::ElementFormControl& control) {
        const auto result = set_form_value(control, string_from(value));
        if (result != RR_OK && result != RR_NONE)
            return result;
        if (disabled == control.IsDisabled())
            return result;

        // RmlUi ignores the select's blur handler once the control is disabled.
        if (disabled) {
            if (auto* select = rmlui_dynamic_cast<Rml::ElementFormControlSelect*>(&control))
                select->HideSelectBox();
        }
        control.SetDisabled(disabled);
        return RR_OK;
    });
}

RrStatus rr_set_property(RrBridge* bridge, std::uint64_t id, RrBytes element, RrBytes name, RrBytes value) noexcept {
    return bridge->with_element(id, element, [name, value](Rml::ElementDocument&, Rml::Element& node) {
        return node.SetProperty(string_from(name), string_from(value)) ? RR_OK : RR_INVALID_PROPERTY;
    });
}

RrStatus rr_set_class(RrBridge* bridge, std::uint64_t id, RrBytes element, RrBytes name, bool enabled) noexcept {
    return bridge->with_element(id, element, [name, enabled](Rml::ElementDocument&, Rml::Element& node) {
        node.SetClass(string_from(name), enabled);
        return RR_OK;
    });
}

RrStatus rr_scroll_to_bottom(RrBridge* bridge, std::uint64_t id, RrBytes element) noexcept {
    return bridge->with_element(id, element, [](Rml::ElementDocument&, Rml::Element& node) {
        node.SetScrollTop(node.GetScrollHeight());
        return RR_OK;
    });
}

RrStatus rr_element_box(RrBridge* bridge, std::uint64_t id, RrBytes element, RrRect* rect) noexcept {
    return bridge->with_element(id, element, [rect](Rml::ElementDocument&, Rml::Element& node) {
        Rml::Rectanglef box;
        if (!node.IsVisible(true) || !Rml::ElementUtilities::GetBoundingBox(box, &node, Rml::BoxArea::Border) ||
            !std::isfinite(box.Left()) || !std::isfinite(box.Top()) || !std::isfinite(box.Right()) || !std::isfinite(box.Bottom()))
            return RR_NONE;
        *rect = {{box.Left(), box.Top()}, {box.Right(), box.Bottom()}};
        return RR_OK;
    });
}

RrStatus rr_hit_test(RrBridge* bridge, float x, float y, RrHit* hit) noexcept {
    *hit = bridge->identify_target(bridge->context->GetElementAtPoint({x, y}));
    return hit->document ? RR_OK : RR_NONE;
}

void rr_process_pointer(RrBridge* bridge, RrPointerCommand command, float x, float y, RrPointerResult* out) noexcept {
    *out = {};
    if (command == RrPointerCommand::Leave) {
        out->processed = bridge->leave_pointer();
        return;
    }
    auto& context = *bridge->context;
    if (command == RrPointerCommand::Move) {
        // The Rust facade bounds-checks the framebuffer coordinates before narrowing.
        bridge->pointer_position = {static_cast<int>(x), static_cast<int>(y)};
        bridge->pointer_inside = true;
        out->processed = true;
        out->consumed = !context.ProcessMouseMove(bridge->pointer_position.x, bridge->pointer_position.y, 0);
        return;
    }
    if (!bridge->pointer_inside ||
        (command == RrPointerCommand::PrimaryDown && bridge->primary_pressed) ||
        (command == RrPointerCommand::PrimaryUp && !bridge->primary_pressed) ||
        (command == RrPointerCommand::Wheel && x == 0.f && y == 0.f))
        return;

    // Refresh RmlUi's hover target at the stored position. The last update/render
    // may have moved or replaced elements underneath a stationary pointer.
    context.ProcessMouseMove(bridge->pointer_position.x, bridge->pointer_position.y, 0);
    out->processed = true;
    if (command == RrPointerCommand::PrimaryDown) {
        bridge->primary_pressed = true;
        out->consumed = !context.ProcessMouseButtonDown(0, 0);
    } else if (command == RrPointerCommand::PrimaryUp) {
        bridge->primary_pressed = false;
        bridge->activation_document = 0;
        bridge->activation_element.clear();
        bridge->collecting_activation = true;
        out->consumed = !context.ProcessMouseButtonUp(0, 0);
        bridge->collecting_activation = false;
        out->activation = {bridge->activation_document, string_view(bridge->activation_element)};
    } else if (command == RrPointerCommand::Wheel) {
        out->consumed = !context.ProcessMouseWheel(Rml::Vector2f{x, y}, 0);
    }
}

RrStatus rr_update(RrBridge* bridge) noexcept {
    return bridge->context->Update() ? RR_OK : RR_NATIVE_FAILURE;
}

RrStatus rr_render(RrBridge* bridge, std::size_t* batch_count) noexcept {
    bridge->renderer.begin_frame(bridge->context->GetDimensions());
    const bool success = bridge->context->Render();
    bridge->renderer.end_frame();
    if (!success)
        return RR_NATIVE_FAILURE;
    *batch_count = bridge->renderer.batches.size();
    return bridge->renderer.failure;
}

void rr_batch(const RrBridge* bridge, std::size_t index, RrBatch* batch) noexcept {
    bridge->renderer.view_batch(index, *batch);
}

RrStatus rr_texture(const RrBridge* bridge, std::uintptr_t id, RrTexture* texture) noexcept {
    return bridge->renderer.view_texture(id, *texture);
}
