#import bevy_core_pipeline::fullscreen_vertex_shader FullscreenVertexOutput

@group(0) @binding(0) var linear_sampler: sampler;
@group(0) @binding(1) var scene_color: texture_2d<f32>;
@group(0) @binding(2) var scene_depth: texture_depth_2d;

struct CelSettings {
    steps: f32,
    quantize_strength: f32,
    texture_detail: f32,
    outline_strength: f32,
    depth_offset: f32,
};
var<push_constant> cel: CelSettings;

const LUMA: vec3<f32> = vec3<f32>(0.2126, 0.7152, 0.0722);
const FXAA_LUMA: vec3<f32> = vec3<f32>(0.299, 0.587, 0.114);

fn sample_color(uv: vec2<f32>) -> vec4<f32> {
    return textureSampleLevel(scene_color, linear_sampler, uv, 0.0);
}

fn linear_depth(p: vec2<i32>) -> f32 {
    let edge = vec2<i32>(textureDimensions(scene_depth)) - vec2<i32>(1);
    let raw = textureLoad(scene_depth, clamp(p, vec2<i32>(0), edge), 0);
    // Finite reverse Z: raw = b / view_depth - a. The common numerator b
    // cancels out because both outline detectors use relative depth.
    return 1.0 / max(raw + cel.depth_offset, 1e-7);
}

fn depth_normal(center: f32, right: f32, up: f32) -> vec3<f32> {
    return normalize(vec3<f32>(vec2<f32>(center - right, center - up) / center, 0.35));
}

@fragment
fn cel_shade(in: FullscreenVertexOutput) -> @location(0) vec4<f32> {
    let texel = sample_color(in.uv);
    var color = texel.rgb;
    let luma = dot(color, LUMA);
    if luma > 1e-5 {
        let d = 2.0 / vec2<f32>(textureDimensions(scene_color));
        let diagonal = vec2<f32>(d.x, -d.y);
        let average = dot(0.25 * (sample_color(in.uv + d).rgb + sample_color(in.uv - d).rgb
            + sample_color(in.uv + diagonal).rgb + sample_color(in.uv - diagonal).rgb), LUMA);
        let banded = floor(average * cel.steps + 0.5) / cel.steps;
        let detail = (luma - average) * cel.texture_detail;
        color = mix(color, color * (max(banded + detail, 0.0) / luma), cel.quantize_strength);
    }

    let p = vec2<i32>(in.position.xy);
    // Ink only the geometry side of silhouettes, not the cleared sky.
    if textureLoad(scene_depth, p, 0) > 0.0 {
        let x = vec2<i32>(1, 0);
        let up = vec2<i32>(0, -1);
        let tl = linear_depth(p - x + up);
        let tc = linear_depth(p + up);
        let tr = linear_depth(p + x + up);
        let ml = linear_depth(p - x);
        let mc = linear_depth(p);
        let mr = linear_depth(p + x);
        let bl = linear_depth(p - x - up);
        let bc = linear_depth(p - up);
        let br = linear_depth(p + x - up);
        let sobel = vec2<f32>((tr + 2.0 * mr + br) - (tl + 2.0 * ml + bl),
                             (tl + 2.0 * tc + tr) - (bl + 2.0 * bc + br));
        let depth_edge = smoothstep(0.075, 0.15, length(sobel) / mc);

        let normal = depth_normal(mc, mr, tc);
        let normal_right = depth_normal(mr, linear_depth(p + 2 * x), tr);
        let normal_up = depth_normal(tc, tr, linear_depth(p + 2 * up));
        let normal_edge = smoothstep(0.60, 1.20,
            2.0 - dot(normal, normal_right) - dot(normal, normal_up));
        // THREE.Color(0x1a1420), converted from sRGB to linear.
        let ink = vec3<f32>(0.01033, 0.006995, 0.01444);
        color = mix(color, ink, max(depth_edge, normal_edge) * cel.outline_strength);
    }
    return vec4<f32>(color, texel.a);
}

fn fxaa_luma(uv: vec2<f32>) -> f32 {
    return dot(sample_color(uv).rgb, FXAA_LUMA);
}

@fragment
fn fxaa(in: FullscreenVertexOutput) -> @location(0) vec4<f32> {
    let texel = 1.0 / vec2<f32>(textureDimensions(scene_color));
    let x = vec2<f32>(texel.x, 0.0);
    let y = vec2<f32>(0.0, texel.y);
    let uv = in.uv;
    let color = sample_color(uv);
    let c = dot(color.rgb, FXAA_LUMA);
    let u = fxaa_luma(uv + y);
    let d = fxaa_luma(uv - y);
    let l = fxaa_luma(uv - x);
    let r = fxaa_luma(uv + x);
    let highest = max(c, max(max(u, d), max(l, r)));
    let contrast = highest - min(c, min(min(u, d), min(l, r)));
    if contrast < max(0.0312, highest * 0.125) {
        return color;
    }

    let dl = fxaa_luma(uv - x - y);
    let dr = fxaa_luma(uv + x - y);
    let ul = fxaa_luma(uv - x + y);
    let ur = fxaa_luma(uv + x + y);
    let horizontal = abs(dl + ul - 2.0 * l) + 2.0 * abs(d + u - 2.0 * c) + abs(dr + ur - 2.0 * r);
    let vertical = abs(ul + ur - 2.0 * u) + 2.0 * abs(l + r - 2.0 * c) + abs(dl + dr - 2.0 * d);
    let is_horizontal = horizontal >= vertical;
    let first = select(l, d, is_horizontal);
    let second = select(r, u, is_horizontal);
    let first_steeper = abs(first - c) >= abs(second - c);
    let average = 0.5 * (c + select(second, first, first_steeper));
    let threshold = 0.25 * max(abs(first - c), abs(second - c));
    let perpendicular = select(x, y, is_horizontal) * select(1.0, -1.0, first_steeper);
    let tangent = select(y, x, is_horizontal);
    let midpoint = uv + 0.5 * perpendicular;

    var distances = vec2<f32>(1.0);
    var ends = vec2<f32>(0.0);
    var reached = vec2<bool>(false);
    for (var i = 1; i < 10; i += 1) {
        if !reached.x {
            ends.x = fxaa_luma(midpoint - distances.x * tangent) - average;
            reached.x = abs(ends.x) >= threshold;
            distances.x += select(1.0, 0.0, reached.x);
        }
        if !reached.y {
            ends.y = fxaa_luma(midpoint + distances.y * tangent) - average;
            reached.y = abs(ends.y) >= threshold;
            distances.y += select(1.0, 0.0, reached.y);
        }
        if all(reached) {
            break;
        }
    }

    let nearer_end = select(ends.y, ends.x, distances.x < distances.y);
    let correct_variation = (nearer_end < 0.0) != (c < average);
    let edge_offset = select(0.0, 0.5 - min(distances.x, distances.y) / (distances.x + distances.y), correct_variation);
    let local_average = (2.0 * (u + d + l + r) + dl + dr + ul + ur) / 12.0;
    let t = clamp(abs(local_average - c) / contrast, 0.0, 1.0);
    let subpixel = t * t * (3.0 - 2.0 * t);
    let offset = max(edge_offset, subpixel * subpixel * 0.75);
    return sample_color(uv + offset * perpendicular);
}

@fragment
fn resolve_scale(in: FullscreenVertexOutput) -> @location(0) vec4<f32> {
    let pixel = fwidth(in.uv);
    let downsample = pixel * vec2<f32>(textureDimensions(scene_color)) > vec2<f32>(1.0001);
    if !any(downsample) {
        return sample_color(in.uv);
    }
    // Integrate over the output pixel when supersampling (a 2x resolve averages
    // exactly four source texels). Upscaled axes keep their bilinear weights.
    let d = select(vec2<f32>(0.0), pixel * 0.25, downsample);
    let diagonal = vec2<f32>(d.x, -d.y);
    return 0.25 * (sample_color(in.uv + d) + sample_color(in.uv - d)
        + sample_color(in.uv + diagonal) + sample_color(in.uv - diagonal));
}
