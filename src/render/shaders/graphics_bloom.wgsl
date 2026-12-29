#import bevy_core_pipeline::fullscreen_vertex_shader FullscreenVertexOutput

@group(0) @binding(0) var linear_sampler: sampler;
@group(0) @binding(1) var source: texture_2d<f32>;
@group(0) @binding(2) var mask_or_mip1: texture_2d<f32>;
@group(0) @binding(3) var mip2: texture_2d<f32>;
@group(0) @binding(4) var mip3: texture_2d<f32>;
@group(0) @binding(5) var mip4: texture_2d<f32>;

struct BloomPreset {
    strength: f32,
    radius: f32,
    threshold: f32,
};
var<push_constant> bloom: BloomPreset;

// Shared tuning with RoseBrowser's refinement preview. Gain is the total
// multiplier outside the silhouette, on top of the grade-scaled intensity.
const REFINE_INTENSITY: f32 = 3.0;
const REFINE_GAIN: f32 = 1.0;
const REFINE_SPREAD: f32 = 1.0;
const REFINE_AURA_STRENGTH: f32 = 0.5;
// SCRIPTS/INIT.LUA setGlowmapSize(256) still sets the blur radius. The halo is
// evaluated on a finer grid, as 256x256 shows blocks on a wide screen.
const REFINE_TEXEL: f32 = 0.00390625;

// Average the mask over one 256x256 texel. The sparse blur taps would otherwise
// skip pixels and draw visible copies of the outline on the finer grid.
@fragment
fn refine_prefilter(in: FullscreenVertexOutput) -> @location(0) vec4<f32> {
    var sum = vec3<f32>(0.0);
    for (var y = 0; y < 4; y++) {
        for (var x = 0; x < 4; x++) {
            let offset = (vec2<f32>(f32(x), f32(y)) - 1.5) * 0.25 * REFINE_TEXEL;
            sum += textureSampleLevel(source, linear_sampler, in.uv + offset, 0.0).rgb;
        }
    }
    return vec4<f32>(sum / 16.0, 1.0);
}

// As in zz_renderer_d3d::fill_glow_vb and blur_glow, offsets use texels of
// the original 256x256 map.
fn refine_sample(uv: vec2<f32>, half_texel: vec2<f32>) -> vec3<f32> {
    let p = clamp(uv, half_texel, vec2<f32>(1.0) - half_texel);
    return textureSampleLevel(source, linear_sampler, p, 0.0).rgb;
}

// Rotate each offset in quarter turns to avoid streaks along thin blades.
fn refine_group(uv: vec2<f32>, texel: vec2<f32>, offset: vec2<f32>) -> vec3<f32> {
    let h = 0.5 * texel;
    let a = offset * texel;
    let b = vec2<f32>(-offset.y, offset.x) * texel;
    return refine_sample(uv + a, h) + refine_sample(uv - a, h)
        + refine_sample(uv + b, h) + refine_sample(uv - b, h);
}

@fragment
fn refine_blur(in: FullscreenVertexOutput) -> @location(0) vec4<f32> {
    let uv = in.uv;
    let texel = vec2<f32>(REFINE_TEXEL * REFINE_SPREAD);
    let sum = refine_group(uv, texel, vec2<f32>(0.42, 0.21))
        + refine_group(uv, texel, vec2<f32>(0.98, -0.38))
        + refine_group(uv, texel, vec2<f32>(0.89, 1.14))
        + refine_group(uv, texel, vec2<f32>(1.91, 0.56));
    // Restore the grade normalization before scaling the eight-tap baseline.
    return vec4<f32>(sum * (8.0 / 16.0 * 1.30 * REFINE_INTENSITY * 15.0 / 255.0), 1.0);
}

@fragment
fn refine_composite(in: FullscreenVertexOutput) -> @location(0) vec4<f32> {
    let halo = textureSampleLevel(source, linear_sampler, in.uv, 0.0).rgb;
    let coverage = textureSampleLevel(mask_or_mip1, linear_sampler, in.uv, 0.0).a;
    // The third slot holds the soft aura in the refinement pass.
    let soft = textureSampleLevel(mip2, linear_sampler, in.uv, 0.0).rgb * (REFINE_AURA_STRENGTH * REFINE_GAIN);
    return vec4<f32>(halo + (halo * (REFINE_GAIN - 1.0) + soft) * (1.0 - coverage), 1.0);
}

@fragment
fn bloom_extract(in: FullscreenVertexOutput) -> @location(0) vec4<f32> {
    let color = textureSampleLevel(source, linear_sampler, in.uv, 0.0).rgb;
    let luma = dot(color, vec3<f32>(0.2126, 0.7152, 0.0722));
    let knee = bloom.threshold * 0.5;
    let contribution = smoothstep(bloom.threshold, bloom.threshold + knee, luma);
    return vec4<f32>(color * contribution, 1.0);
}

// The offsets are measured in destination texels, including when the horizontal
// blur also downsamples. Five linear samples give the web shader's 9-tap kernel.
fn gaussian(uv: vec2<f32>, texel_step: vec2<f32>) -> vec4<f32> {
    let d1 = texel_step * (bloom.radius * 1.3846153846);
    let d2 = texel_step * (bloom.radius * 3.2307692308);
    let color = textureSampleLevel(source, linear_sampler, uv, 0.0).rgb * 0.2270270270
        + (textureSampleLevel(source, linear_sampler, uv + d1, 0.0).rgb
            + textureSampleLevel(source, linear_sampler, uv - d1, 0.0).rgb) * 0.3162162162
        + (textureSampleLevel(source, linear_sampler, uv + d2, 0.0).rgb
            + textureSampleLevel(source, linear_sampler, uv - d2, 0.0).rgb) * 0.0702702703;
    return vec4<f32>(color, 1.0);
}

@fragment
fn bloom_horizontal(in: FullscreenVertexOutput) -> @location(0) vec4<f32> {
    return gaussian(in.uv, vec2<f32>(dpdx(in.uv.x), 0.0));
}

@fragment
fn bloom_vertical(in: FullscreenVertexOutput) -> @location(0) vec4<f32> {
    return gaussian(in.uv, vec2<f32>(0.0, dpdy(in.uv.y)));
}

@fragment
fn bloom_composite(in: FullscreenVertexOutput) -> @location(0) vec4<f32> {
    let color = textureSampleLevel(source, linear_sampler, in.uv, 0.0).rgb * 0.3125
        + textureSampleLevel(mask_or_mip1, linear_sampler, in.uv, 0.0).rgb * 0.25
        + textureSampleLevel(mip2, linear_sampler, in.uv, 0.0).rgb * 0.1875
        + textureSampleLevel(mip3, linear_sampler, in.uv, 0.0).rgb * 0.15
        + textureSampleLevel(mip4, linear_sampler, in.uv, 0.0).rgb * 0.125;
    return vec4<f32>(color * bloom.strength, 1.0);
}
