// Verbatim WGSL port of KMP `LIQUID_GLASS_SKSL` (`LiquidGlass.kt:370-448`):
// real backdrop Gaussian sample + lens rim bend + RGB chromatic dispersion (1.00/1.12/1.26)
// + saturation + tintMul/tintAdd + directional rim specular light + touch spotlight.

struct LiquidGlassUniforms {
    origin_size: vec4<f32>,          // xy = deformed glass origin px, zw = deformed size px
    radius_bezel_bend_dpx: vec4<f32>,// x = radius px, y = bezel px, z = bend px, w = dpx
    touch_press_sat: vec4<f32>,      // xy = touch px, z = held press (0..1), w = saturation
    tint_flags: vec4<f32>,           // x = tintMul, y = tintAdd, z = seeThrough, w = is_srgb
    capture_valid: vec4<f32>,        // xy = capture min px, zw = capture max px
    tex_and_mode: vec4<f32>,         // x = tex_w, y = tex_h, z = has_backdrop (0/1), w = fallback_alpha
    fallback_rgb: vec4<f32>,         // xyz = fallback tint rgb, w = border_alpha
    anim_params: vec4<f32>,          // x = panel_alpha (0..1), y = blur_scale (2.0 or 4.0), zw = unused
};

@group(0) @binding(0)
var<uniform> u: LiquidGlassUniforms;
@group(0) @binding(1)
var blurred_tex: texture_2d<f32>;
@group(0) @binding(2)
var linear_sampler: sampler;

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

fn sd_round(p: vec2<f32>, c: vec2<f32>, h: vec2<f32>, r: f32) -> f32 {
    let q = abs(p - c) - (h - vec2<f32>(r));
    return length(max(q, vec2<f32>(0.0))) + min(max(q.x, q.y), 0.0) - r;
}

fn chan_to_linear(c_in: f32) -> f32 {
    let c = clamp(c_in, 0.0, 1.0);
    if c <= 0.04045 {
        return c / 12.92;
    }
    return pow((c + 0.055) / 1.055, 2.4);
}

fn to_linear(rgb: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(chan_to_linear(rgb.x), chan_to_linear(rgb.y), chan_to_linear(rgb.z));
}

fn chan_to_srgb(c_in: f32) -> f32 {
    let c = clamp(c_in, 0.0, 1.0);
    if c <= 0.0031308 {
        return c * 12.92;
    }
    return 1.055 * pow(c, 1.0 / 2.4) - 0.055;
}

fn to_srgb(rgb: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(chan_to_srgb(rgb.x), chan_to_srgb(rgb.y), chan_to_srgb(rgb.z));
}

@fragment
fn fs_main(in: VertexOut) -> @location(0) vec4<f32> {
    let origin = u.origin_size.xy;
    let size = max(u.origin_size.zw, vec2<f32>(1.0, 1.0));
    let h = size * 0.5;
    let c = origin + h;
    let r = min(u.radius_bezel_bend_dpx.x, min(h.x, h.y));
    let bezel = max(u.radius_bezel_bend_dpx.y, 1.0);
    let bend = u.radius_bezel_bend_dpx.z;
    let dpx = max(u.radius_bezel_bend_dpx.w, 1.0);

    let coord = in.pos.xy;
    let d = sd_round(coord, c, h, r);
    if d > 0.5 {
        return vec4<f32>(0.0);
    }

    let inside = -d;
    let press = clamp(u.touch_press_sat.z, 0.0, 1.0);
    let is_edge = inside < bezel;
    var n = vec2<f32>(0.0, -1.0);
    var lens = 0.0;
    if is_edge {
        let e = 0.75 * dpx;
        let n_raw = vec2<f32>(
            sd_round(coord + vec2<f32>(e, 0.0), c, h, r) - sd_round(coord - vec2<f32>(e, 0.0), c, h, r),
            sd_round(coord + vec2<f32>(0.0, e), c, h, r) - sd_round(coord - vec2<f32>(0.0, e), c, h, r),
        );
        let nl = length(n_raw);
        n = select(vec2<f32>(0.0, -1.0), n_raw / nl, nl > 0.0001);
        let x = clamp(1.0 - inside / bezel, 0.0, 1.0);
        lens = bend * (1.0 + 0.35 * press) * (1.0 - sqrt(max(1.0 - x * x, 0.0)));
    }

    var col_rgb = u.fallback_rgb.rgb;
    var pa = u.tex_and_mode.w;

    if u.tex_and_mode.z > 0.5 {
        let blur_scale = max(u.anim_params.y, 1.0);
        let blur_tex_size = max(vec2<f32>(textureDimensions(blurred_tex)), vec2<f32>(1.0, 1.0));
        let reg_min = u.capture_valid.xy / blur_scale;
        let reg_max = u.capture_valid.zw / blur_scale;
        let min_p = max(reg_min + vec2<f32>(0.5, 0.5), vec2<f32>(0.5, 0.5));
        let max_p = min(
            max(reg_max - vec2<f32>(0.52, 0.52), min_p),
            blur_tex_size - vec2<f32>(0.52, 0.52),
        );

        var sampled: vec3<f32>;
        if is_edge && lens > 0.01 {
            let uv_r = clamp((coord + n * (lens * 1.00)) / blur_scale, min_p, max_p) / blur_tex_size;
            let uv_g = clamp((coord + n * (lens * 1.12)) / blur_scale, min_p, max_p) / blur_tex_size;
            let uv_b = clamp((coord + n * (lens * 1.26)) / blur_scale, min_p, max_p) / blur_tex_size;

            let sr = textureSampleLevel(blurred_tex, linear_sampler, uv_r, 0.0);
            let sg = textureSampleLevel(blurred_tex, linear_sampler, uv_g, 0.0);
            let sb = textureSampleLevel(blurred_tex, linear_sampler, uv_b, 0.0);

            pa = mix(1.0, clamp((sr.a + sg.a + sb.a) / 3.0, 0.0, 1.0), u.tint_flags.z);
            sampled = vec3<f32>(sr.r, sg.g, sb.b) / max(pa, 0.02);
        } else {
            let uv_c = clamp(coord / blur_scale, min_p, max_p) / blur_tex_size;
            let sc = textureSampleLevel(blurred_tex, linear_sampler, uv_c, 0.0);
            pa = mix(1.0, clamp(sc.a, 0.0, 1.0), u.tint_flags.z);
            sampled = sc.rgb / max(pa, 0.02);
        }
        if u.tint_flags.w > 0.5 {
            sampled = to_srgb(sampled);
        }
        col_rgb = clamp(sampled, vec3<f32>(0.0), vec3<f32>(1.0));
    }

    let l = dot(col_rgb, vec3<f32>(0.299, 0.587, 0.114));
    col_rgb = mix(vec3<f32>(l), col_rgb, u.touch_press_sat.w);
    col_rgb = clamp(col_rgb * u.tint_flags.x + vec3<f32>(u.tint_flags.y), vec3<f32>(0.0), vec3<f32>(1.0));

    var light = 0.0;
    if press > 0.001 {
        let to_touch = u.touch_press_sat.xy - coord;
        light += press * 0.16 * exp(-dot(to_touch, to_touch) / (2.0 * (34.0 * dpx) * (34.0 * dpx)));
    }
    if is_edge {
        let default_dir = vec2<f32>(-0.6, -0.8);
        var light_dir = default_dir;
        if press > 0.001 {
            let to_touch = u.touch_press_sat.xy - coord;
            let touch_dir = select(default_dir, normalize(to_touch), length(to_touch) > 1.0);
            light_dir = normalize(mix(default_dir, touch_dir, press));
        }
        let facing = dot(n, light_dir);

        let rim_band = 1.0 - smoothstep(0.0, 1.5 * dpx, inside);
        let glow_band = 1.0 - smoothstep(0.0, 10.0 * dpx, inside);
        let rim = rim_band * (0.22 + 0.60 * pow(max(facing, 0.0), 1.5) + 0.18 * pow(max(-facing, 0.0), 2.0));
        let glow = glow_band * 0.08 * (0.4 + 0.6 * max(facing, 0.0));
        let border = (1.0 - smoothstep(0.0, 0.9 * dpx, inside)) * u.fallback_rgb.w;
        light += rim + glow + border;
    }
    let cover = clamp(0.5 - d, 0.0, 1.0);
    let out_a = clamp(max(pa, light), 0.0, 1.0);
    var straight_rgb = clamp((col_rgb * pa + vec3<f32>(light)) / max(out_a, 0.001), vec3<f32>(0.0), vec3<f32>(1.0));
    if u.tint_flags.w > 0.5 {
        straight_rgb = to_linear(straight_rgb);
    }
    return vec4<f32>(straight_rgb, out_a * cover * clamp(u.anim_params.x, 0.0, 1.0));
}
