// Separable downsampled Gaussian blur pass for KMP Liquid Glass shared backdrop capture.

struct BlurUniforms {
    region_min_max: vec4<f32>, // xy = src region min px, zw = src region max px
    dir_sigma_scale: vec4<f32>, // xy = blur direction, z = sigma px, w = src downsample scale (2.0/4.0 H, 1.0 V)
};

@group(0) @binding(0)
var<uniform> u: BlurUniforms;
@group(0) @binding(1)
var src_tex: texture_2d<f32>;
@group(0) @binding(2)
var src_sampler: sampler;

struct VertexOut {
    @builtin(position) pos: vec4<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) vi: u32) -> VertexOut {
    var positions = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -3.0),
        vec2<f32>( 3.0,  1.0),
        vec2<f32>(-1.0,  1.0),
    );
    var out: VertexOut;
    out.pos = vec4<f32>(positions[vi], 0.0, 1.0);
    return out;
}

@fragment
fn fs_main(in: VertexOut) -> @location(0) vec4<f32> {
    let tex_size = max(vec2<f32>(textureDimensions(src_tex)), vec2<f32>(1.0, 1.0));
    let reg_min = max(u.region_min_max.xy, vec2<f32>(0.0, 0.0));
    let reg_max = min(max(u.region_min_max.zw, reg_min + vec2<f32>(1.0, 1.0)), tex_size);
    let src_scale = max(u.dir_sigma_scale.w, 1.0);
    let min_uv = (reg_min + vec2<f32>(0.5, 0.5)) / tex_size;
    let max_uv = max(reg_max - vec2<f32>(0.52, 0.52), reg_min + vec2<f32>(0.5, 0.5)) / tex_size;

    let sigma = max(u.dir_sigma_scale.z, 0.5);
    let radius = clamp(sigma * 2.5, 1.0, 44.0);
    let half_taps = clamp(i32(ceil(radius / (3.2 * src_scale))), 2, 4);
    let unit_step = radius / f32(half_taps * 2);
    let dir = u.dir_sigma_scale.xy;
    let base_px = in.pos.xy * src_scale;
    let center_uv = clamp(base_px / tex_size, min_uv, max_uv);
    var acc = textureSampleLevel(src_tex, src_sampler, center_uv, 0.0);
    var wsum = 1.0;
    let inv_two_s2 = 1.0 / (2.0 * sigma * sigma);
    for (var k: i32 = 1; k <= half_taps; k = k + 1) {
        let kf = f32(k);
        let d1 = (kf * 2.0 - 1.0) * unit_step;
        let d2 = (kf * 2.0) * unit_step;
        let w1 = exp(-(d1 * d1) * inv_two_s2);
        let w2 = exp(-(d2 * d2) * inv_two_s2);
        let w = w1 + w2;
        let d_avg = (d1 * w1 + d2 * w2) / max(w, 1e-6);
        let off = dir * d_avg;
        let uv_pos = clamp((base_px + off) / tex_size, min_uv, max_uv);
        let uv_neg = clamp((base_px - off) / tex_size, min_uv, max_uv);
        acc += (textureSampleLevel(src_tex, src_sampler, uv_pos, 0.0)
            + textureSampleLevel(src_tex, src_sampler, uv_neg, 0.0)) * w;
        wsum += 2.0 * w;
    }
    return acc / max(wsum, 0.0001);
}
