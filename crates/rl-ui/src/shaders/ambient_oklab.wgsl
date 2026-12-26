// Exact WGSL port of Record Labs `AmbientShader.SKSL` (16-point OKLab Gaussian RBF ambient drift),
// split into a quarter-resolution RBF pass (`fs_offscreen`) and a full-resolution dithered/AA composite (`fs_composite`).

struct AmbientUniforms {
    resolution_time_spread: vec4<f32>, // x = width px, y = height px, z = time (s), w = spread
    dim_pad: vec4<f32>,                // x = dim alpha, y = is_srgb, z = corner_radius px, w = alpha
    origin_size: vec4<f32>,            // xy = bounds origin px, zw = bounds size px
    colors: array<vec4<f32>, 16>,      // xyz = OKLab (L, a, b)
    seeds: array<vec4<f32>, 16>,       // x, y = base uv, z, w = phase seeds
};

@group(0) @binding(0)
var<uniform> u: AmbientUniforms;
@group(0) @binding(1)
var offscreen_tex: texture_2d<f32>;
@group(0) @binding(2)
var linear_sampler: sampler;

struct VertexOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) vi: u32) -> VertexOut {
    var positions = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -3.0),
        vec2<f32>( 3.0,  1.0),
        vec2<f32>(-1.0,  1.0),
    );
    let p = positions[vi];
    var out: VertexOut;
    out.pos = vec4<f32>(p, 0.0, 1.0);
    // Normalized [0..1] top-down UV coordinates matching Skia SkSL fragCoord / resolution.
    out.uv = vec2<f32>((p.x + 1.0) * 0.5, (1.0 - p.y) * 0.5);
    return out;
}

fn hash12(p: vec2<f32>) -> f32 {
    return fract(52.9829189 * fract(dot(p, vec2<f32>(0.06711056, 0.00583715))));
}

fn oklab_to_linear(c: vec3<f32>) -> vec3<f32> {
    let l_ = c.x + 0.3963377774 * c.y + 0.2158037573 * c.z;
    let m_ = c.x - 0.1055613458 * c.y - 0.0638541728 * c.z;
    let s_ = c.x - 0.0894841775 * c.y - 1.2914855480 * c.z;
    let l = l_ * l_ * l_;
    let m = m_ * m_ * m_;
    let s = s_ * s_ * s_;
    return vec3<f32>(
         4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s,
        -1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s,
        -0.0041960863 * l - 0.7034186147 * m + 1.7076147010 * s,
    );
}

fn to_srgb(c_in: f32) -> f32 {
    let c = clamp(c_in, 0.0, 1.0);
    if c <= 0.0031308 {
        return c * 12.92;
    }
    return 1.055 * pow(c, 1.0 / 2.4) - 0.055;
}

fn to_linear(c_in: f32) -> f32 {
    let c = clamp(c_in, 0.0, 1.0);
    if c <= 0.04045 {
        return c / 12.92;
    }
    return pow((c + 0.055) / 1.055, 2.4);
}

fn sd_rounded_box(p: vec2<f32>, b: vec2<f32>, r: f32) -> f32 {
    let q = abs(p) - b + vec2<f32>(r, r);
    return min(max(q.x, q.y), 0.0) + length(max(q, vec2<f32>(0.0))) - r;
}

@fragment
fn fs_offscreen(in: VertexOut) -> @location(0) vec4<f32> {
    let res = max(u.resolution_time_spread.xy, vec2<f32>(1.0, 1.0));
    let uv = in.uv;
    let aspect = res.x / res.y;
    let t = u.resolution_time_spread.z;
    let spread = max(u.resolution_time_spread.w, 0.05);

    var w = uv;
    w += 0.110 * vec2<f32>(sin(uv.y * 2.4 + t * 0.23), cos(uv.x * 2.0 - t * 0.19));
    w += 0.050 * vec2<f32>(sin((uv.x + uv.y) * 4.3 - t * 0.31), cos((uv.x - uv.y) * 3.7 + t * 0.27));

    var acc = vec3<f32>(0.0);
    var wsum = 0.0;
    var chroma_sum = 0.0;
    let inv_spread = 1.0 / spread;

    for (var i = 0u; i < 16u; i = i + 1u) {
        let s = u.seeds[i];
        var d = w - s.xy;
        d.x = d.x * aspect;
        let wt = exp(-dot(d, d) * inv_spread);
        acc += u.colors[i].xyz * wt;
        chroma_sum += s.z * wt;
        wsum += wt;
    }

    var lab = acc / max(wsum, 1e-5);
    let chroma = length(lab.yz);
    let wanted = chroma_sum / max(wsum, 1e-5);
    if chroma > 1e-4 {
        let boosted = lab.yz * mix(1.0, wanted / chroma, 0.4 * smoothstep(0.0, 0.03, chroma));
        lab = vec3<f32>(lab.x, boosted.x, boosted.y);
    }

    let lin = oklab_to_linear(lab);
    let srgb_dim = clamp(
        vec3<f32>(to_srgb(lin.x), to_srgb(lin.y), to_srgb(lin.z)),
        vec3<f32>(0.0),
        vec3<f32>(1.0),
    ) * (1.0 - clamp(u.dim_pad.x, 0.0, 0.9));
    if u.dim_pad.y > 0.5 {
        return vec4<f32>(
            vec3<f32>(to_linear(srgb_dim.x), to_linear(srgb_dim.y), to_linear(srgb_dim.z)),
            1.0,
        );
    }
    return vec4<f32>(srgb_dim, 1.0);
}

@fragment
fn fs_composite(in: VertexOut) -> @location(0) vec4<f32> {
    let origin = u.origin_size.xy;
    let res = max(u.origin_size.zw, vec2<f32>(1.0, 1.0));
    let local_xy = in.pos.xy - origin;
    let uv = local_xy / res;
    if uv.x < 0.0 || uv.y < 0.0 || uv.x > 1.0 || uv.y > 1.0 {
        return vec4<f32>(0.0);
    }

    let t = u.resolution_time_spread.z;
    var col = textureSampleLevel(offscreen_tex, linear_sampler, clamp(uv, vec2<f32>(0.0), vec2<f32>(1.0)), 0.0).rgb;
    let dither_amp = select(2.0 / 255.0, 1.2 / 255.0, u.dim_pad.y > 0.5);
    col += (hash12(in.pos.xy + vec2<f32>(fract(t * 7.0))) - 0.5) * dither_amp;
    col = clamp(col, vec3<f32>(0.0), vec3<f32>(1.0));

    let raw_r = u.dim_pad.z;
    var aa = 1.0;
    if abs(raw_r) > 0.25 {
        let top_only = raw_r < 0.0;
        let rad = clamp(abs(raw_r), 0.0, min(res.x, res.y) * 0.5);
        let local_p = local_xy - res * 0.5;
        let eff_r = select(rad, select(0.0, rad, local_p.y < 0.0), top_only);
        let sdf = sd_rounded_box(local_p, res * 0.5, eff_r);
        aa = select(1.0, clamp(0.5 - sdf, 0.0, 1.0), eff_r > 0.25);
    }
    let out_alpha = aa * clamp(u.dim_pad.w, 0.0, 1.0);
    if out_alpha <= 0.001 {
        return vec4<f32>(0.0);
    }
    return vec4<f32>(clamp(col, vec3<f32>(0.0), vec3<f32>(1.0)), out_alpha);
}
