// Full-resolution WGSL shader matching the exact Stitch "Analog Cosmic Prism & Film-Grain"
// CSS/SVG backgrounds 1:1, with smooth continuous living drift and seamless morphing across all 13 slides.
//
// Four exact Stitch moods:
//   - Mood A (nebula_weight): Blurred velvety emerald-moss & sky-mist radial domes + crisp 4-pt starburst
//   - Mood B (vortex_weight): Opposing corner radial washes + soft blurred diagonal S-curve ribbon + core bloom
//   - Mood C (horizon_weight + prism_rainbow_weight): Elliptical planetary rainbow prism arc + twin 4-pt stars
//   - Mood D (horizon_weight, prism=0): Elliptical solar eclipse amber rim + steel-blue corona + crest flare

struct CosmicStoryUniforms {
    origin_size: vec4<f32>,   // xy = bounds origin px, zw = bounds size px
    frame_meta: vec4<f32>,    // x = time_secs, y = is_srgb, z = alpha, w = aspect
    bg_top_hw: vec4<f32>,     // xyz = upper sky radial tint RGB, w = horizon_weight
    bg_bot_vw: vec4<f32>,     // xyz = base obsidian RGB, w = vortex_weight
    rim_nw: vec4<f32>,        // xyz = primary rim/nebula/vortex RGB, w = nebula_weight
    corona_pw: vec4<f32>,     // xyz = secondary corona/mist/ice RGB, w = prism_rainbow_weight
    accent_grain: vec4<f32>,  // xyz = warm accent / peach flare RGB, w = grain_strength
    horizon_geom: vec4<f32>,  // xy = ellipse center UV, zw = ellipse radii (rx, ry) in UV space
    vortex_geom: vec4<f32>,   // xy = vortex focal center UV, z = diagonal angle rad, w = S-curve amp
    nebula_geom: vec4<f32>,   // x = dome shift X, y = dome height scale, z = phase, w = crest_flare_weight (Mood D) / crisp_limb_weight (Mood C)
    star1: vec4<f32>,         // xy = UV pos, z = size (min-dim units), w = intensity
    star2: vec4<f32>,         // xy = UV pos, z = size (min-dim units), w = intensity
};

@group(0) @binding(0)
var<uniform> u: CosmicStoryUniforms;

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

fn to_linear(c_in: f32) -> f32 {
    let c = clamp(c_in, 0.0, 1.0);
    if c <= 0.04045 {
        return c / 12.92;
    }
    return pow((c + 0.055) / 1.055, 2.4);
}

fn hash21(p_in: vec2<f32>) -> f32 {
    var p = fract(p_in * vec2<f32>(123.34, 456.21));
    p += dot(p, p + 45.32);
    return fract(p.x * p.y);
}

// Smooth elliptical radial stop helper matching CSS `radial-gradient(rx ry at cx cy)`.
fn ellipse_r(uv: vec2<f32>, center: vec2<f32>, radii: vec2<f32>) -> f32 {
    return length((uv - center) / max(radii, vec2<f32>(0.01, 0.01)));
}

// Crisp thin-ray 4-point starburst matching Stitch's SVG astronomical sky flares.
fn stitch_starburst(p_norm: vec2<f32>, center: vec2<f32>, sz: f32, intensity: f32, t: f32, phase: f32) -> f32 {
    if intensity <= 0.005 || sz <= 0.001 {
        return 0.0;
    }
    let d = p_norm - center;
    let dist = length(d);
    let twinkle = 0.88 + 0.12 * sin(t * 1.35 + phase);
    let halo = 0.42 * exp(-dist * dist / (sz * sz * 0.42));
    let core = exp(-dist * dist / (sz * sz * 0.025));

    // Exact diamond 4-point silhouette tapering cleanly along X and Y axes
    let ax = abs(d.x) / sz;
    let ay = abs(d.y) / sz;
    let spike_v = smoothstep(0.11 * max(1.0 - ay * 0.92, 0.0), 0.0, ax) * smoothstep(1.05, 0.0, ay);
    let spike_h = smoothstep(0.11 * max(1.0 - ax * 0.92, 0.0), 0.0, ay) * smoothstep(1.05, 0.0, ax);
    return clamp(halo + core * 0.85 + max(spike_h, spike_v) * 0.95, 0.0, 1.8) * intensity * twinkle;
}

@fragment
fn fs_main(in: VertexOut) -> @location(0) vec4<f32> {
    let origin = u.origin_size.xy;
    let res = max(u.origin_size.zw, vec2<f32>(1.0, 1.0));
    let local_xy = in.pos.xy - origin;
    let uv = local_xy / res;
    if uv.x < -0.001 || uv.y < -0.001 || uv.x > 1.001 || uv.y > 1.001 {
        return vec4<f32>(0.0);
    }

    let min_dim = max(min(res.x, res.y), 1.0);
    let norm_scale = res / min_dim;
    let p_norm = (uv - 0.5) * norm_scale;

    let t = u.frame_meta.x;
    let out_alpha = clamp(u.frame_meta.z, 0.0, 1.0);

    let sky_tint = u.bg_top_hw.xyz;
    let hw = clamp(u.bg_top_hw.w, 0.0, 1.5);
    let obsidian = u.bg_bot_vw.xyz;
    let vw = clamp(u.bg_bot_vw.w, 0.0, 1.5);
    let rim_col = u.rim_nw.xyz;
    let nw = clamp(u.rim_nw.w, 0.0, 1.5);
    let corona_col = u.corona_pw.xyz;
    let pw = clamp(u.corona_pw.w, 0.0, 1.5);
    let accent_col = u.accent_grain.xyz;
    let grain_amp = clamp(u.accent_grain.w, 0.0, 0.14);

    // -----------------------------------------------------------------------
    // Base Layer: Exact Stitch Obsidian Void (#0B0D12) + Top Sky Radial Wash
    // -----------------------------------------------------------------------
    let sky_drift = vec2<f32>(sin(t * 0.18) * 0.04, cos(t * 0.14) * 0.025);
    let sky_r = ellipse_r(uv, vec2<f32>(0.54, 0.08) + sky_drift, vec2<f32>(0.96, 0.72));
    let sky_wash = 1.0 - smoothstep(0.0, 0.85, sky_r);
    var col = mix(obsidian, sky_tint, sky_wash * 0.74);

    // -----------------------------------------------------------------------
    // Layer 1: Exact Stitch Elliptical Planetary Horizon (Mood C & Mood D)
    // -----------------------------------------------------------------------
    if hw > 0.002 {
        let h_drift = vec2<f32>(sin(t * 0.24) * 0.026, cos(t * 0.18) * 0.016);
        let h_center = u.horizon_geom.xy + h_drift;
        let h_radii = max(u.horizon_geom.zw * (1.0 + 0.010 * sin(t * 0.20)), vec2<f32>(0.25, 0.20));
        let r = ellipse_r(uv, h_center, h_radii);
        let planet_dark = vec3<f32>(0.027, 0.031, 0.047); // #07080C

        // Mood C: Exact Stitch Rainbow Prism Horizon stops (coral -> amber -> emerald -> sky -> indigo)
        if pw > 0.002 {
            let glow_w = pw * hw;
            let coral = vec3<f32>(0.984, 0.443, 0.522);   // #FB7185
            let amber = vec3<f32>(0.984, 0.749, 0.141);   // #FBBF24
            let emerald = vec3<f32>(0.204, 0.827, 0.600); // #34D399
            let sky = vec3<f32>(0.220, 0.741, 0.973);     // #38BDF8
            let indigo = vec3<f32>(0.118, 0.227, 0.541);  // #1E3A8A
            let white_limb = vec3<f32>(1.000, 0.961, 0.933); // #FFF5EE

            // Blend silhouette darkening inside r < 0.48
            let sil_mask = 1.0 - smoothstep(0.455, 0.492, r);
            col = mix(col, planet_dark, sil_mask * clamp(glow_w, 0.0, 1.0));

            // Soft blurred prism-arc-glow bands matching Stitch CSS stops
            let g_coral   = exp(-pow((r - 0.505) / 0.028, 2.0));
            let g_amber   = exp(-pow((r - 0.532) / 0.030, 2.0));
            let g_emerald = exp(-pow((r - 0.560) / 0.034, 2.0));
            let g_sky     = exp(-pow((r - 0.595) / 0.044, 2.0));
            let g_indigo  = exp(-pow((r - 0.660) / 0.072, 2.0));

            var prism_glow = coral * g_coral * 0.72
                + amber * g_amber * 0.68
                + emerald * g_emerald * 0.56
                + sky * g_sky * 0.48
                + indigo * g_indigo * 0.26;
            // Subtle per-slide chromatic lean so Slides 01, 06, 09, 13 feel distinct yet cohesive
            prism_glow = mix(prism_glow, prism_glow * (0.76 + 0.42 * rim_col), 0.16);
            col += prism_glow * glow_w;

            // Crisp inner rainbow limb (prism-arc-crisp), gated per slide by nebula_geom.w
            let crisp_w = clamp(u.nebula_geom.w, 0.0, 1.5);
            if crisp_w > 0.002 {
                let c_white   = exp(-pow((r - 0.493) / 0.009, 2.0));
                let c_coral   = exp(-pow((r - 0.508) / 0.011, 2.0));
                let c_amber   = exp(-pow((r - 0.524) / 0.012, 2.0));
                let c_emerald = exp(-pow((r - 0.544) / 0.014, 2.0));
                let c_sky     = exp(-pow((r - 0.570) / 0.018, 2.0));
                col += (white_limb * c_white * 0.78
                    + coral * c_coral * 0.46
                    + amber * c_amber * 0.38
                    + emerald * c_emerald * 0.28
                    + sky * c_sky * 0.20) * glow_w * crisp_w;
            }
        }

        // Mood D: Exact Stitch Solar Eclipse Horizon stops (peach-white -> ember -> amber -> steel-blue corona)
        let eclipse_w = clamp(hw * (1.0 - min(pw, 1.0)), 0.0, 1.0);
        if eclipse_w > 0.002 {
            let sil_mask = 1.0 - smoothstep(0.440, 0.474, r);
            col = mix(col, vec3<f32>(0.027, 0.031, 0.043), sil_mask * eclipse_w);

            let peach_white = vec3<f32>(1.000, 0.929, 0.835); // #FFEDD5
            let g_ember  = exp(-pow((r - 0.486) / 0.024, 2.0));
            let g_amber  = exp(-pow((r - 0.514) / 0.034, 2.0));
            let g_corona = exp(-pow((r - 0.578) / 0.068, 2.0));
            let g_deep   = exp(-pow((r - 0.675) / 0.095, 2.0));

            col += (rim_col * g_ember * 0.78
                + accent_col * g_amber * 0.52
                + corona_col * g_corona * 0.40
                + vec3<f32>(0.118, 0.227, 0.541) * g_deep * 0.22) * eclipse_w;

            // Crisp fiery inner rim (eclipse-rim)
            let c_white = exp(-pow((r - 0.475) / 0.007, 2.0));
            let c_ember = exp(-pow((r - 0.490) / 0.011, 2.0));
            col += (peach_white * c_white * 0.88 + rim_col * c_ember * 0.54) * eclipse_w;

            // Optional solar eclipse crest flare right on top of the ellipse
            let crest_w = clamp(u.nebula_geom.w, 0.0, 1.5);
            if crest_w > 0.002 {
                let crest_uv = h_center + vec2<f32>(sin(t * 0.22) * 0.02, -h_radii.y * 0.482);
                let crest_p = (crest_uv - 0.5) * norm_scale;
                let flare_val = stitch_starburst(p_norm, crest_p, 0.068, 0.90 * crest_w * eclipse_w, t, 0.7);
                col += mix(vec3<f32>(1.0, 0.99, 0.97), rim_col, 0.22) * flare_val;
            }
        }

        // Subtle Stitch bottom vignette matching `from-obsidian-void/80 via-obsidian-void/35 to-transparent`
        let bot_fade = smoothstep(0.84, 1.0, uv.y) * 0.58 * hw;
        col = mix(col, obsidian, bot_fade);
    }

    // -----------------------------------------------------------------------
    // Layer 2: Exact Stitch Swirling Prismatic Vortex (Mood B)
    // -----------------------------------------------------------------------
    if vw > 0.002 {
        let v_drift = vec2<f32>(sin(t * 0.20 + 0.5) * 0.030, cos(t * 0.16) * 0.022);
        let v_center = u.vortex_geom.xy + v_drift;

        // Exact Stitch opposing corner atmospheric washes (`mood-b-sky`)
        let ice_pos = vec2<f32>(0.85, 0.15) - v_drift * 0.8;
        let peach_pos = vec2<f32>(0.15, 0.85) + v_drift * 0.8;
        let ice_w = exp(-pow(ellipse_r(uv, ice_pos, vec2<f32>(0.78, 0.62)), 1.7));
        let peach_w = exp(-pow(ellipse_r(uv, peach_pos, vec2<f32>(0.78, 0.62)), 1.7));
        let lav_w = exp(-pow(ellipse_r(uv, vec2<f32>(0.50, 0.50) + v_drift * 0.6, vec2<f32>(0.72, 0.54)), 1.8));
        col += (corona_col * ice_w * 0.22
            + accent_col * peach_w * 0.20
            + rim_col * lav_w * 0.15) * vw;

        // Exact Stitch soft-blurred diagonal S-curve luminous ribbon anchored at viewport center
        let rib_center = vec2<f32>(0.50, 0.50) + v_drift * 0.65;
        let dv = uv - rib_center;
        let ang = u.vortex_geom.z + sin(t * 0.18) * 0.05;
        let ca = cos(-ang);
        let sa = sin(-ang);
        let rv = vec2<f32>(dv.x * ca - dv.y * sa, dv.x * sa + dv.y * ca);
        let s_amp = u.vortex_geom.w;
        let s_y = rv.y - s_amp * sin(rv.x * 2.8 + t * 0.24) * exp(-rv.x * rv.x * 1.4);

        let ribbon = exp(-pow(s_y / 0.145, 2.0)) * 0.72 + exp(-pow(s_y / 0.055, 2.0)) * 0.28;
        let grad_mix = clamp(0.5 + rv.x * 1.10, 0.0, 1.0);
        let rib_col = mix(
            mix(accent_col, rim_col, smoothstep(0.0, 0.52, grad_mix)),
            corona_col,
            smoothstep(0.46, 1.0, grad_mix),
        );
        col += rib_col * ribbon * 0.42 * vw;

        // Exact Stitch circular warm white-gold focal bloom (`vortexCore`)
        let vc_p = (v_center - 0.5) * norm_scale;
        let core_d = length(p_norm - vc_p) / 0.22;
        let core_bloom = exp(-core_d * core_d * 2.2) * 0.38 + exp(-core_d * core_d * 10.0) * 0.44;
        col += mix(vec3<f32>(1.0, 0.985, 0.945), accent_col, 0.34) * core_bloom * vw;
    }

    // -----------------------------------------------------------------------
    // Layer 3: Exact Stitch Blurred Velvety Nebula Mist Domes (Mood A)
    // -----------------------------------------------------------------------
    if nw > 0.002 {
        let shift = u.nebula_geom.x + sin(t * 0.21) * 0.032;
        let h_sc = max(u.nebula_geom.y, 0.55);
        let lift = cos(t * 0.18 + u.nebula_geom.z) * 0.020;

        // Left emerald-moss dome (22%, 90%)
        let l_r = ellipse_r(uv, vec2<f32>(0.22 + shift, 0.92 + lift), vec2<f32>(0.56, 0.34 * h_sc));
        let l_glow = exp(-l_r * l_r * 1.85);
        let l_deep = rim_col * 0.26;
        col += mix(l_deep, rim_col * 0.96, exp(-l_r * l_r * 3.8)) * l_glow * 0.44 * nw;

        // Right sky-mist dome (78%, 92%)
        let r_r = ellipse_r(uv, vec2<f32>(0.78 - shift * 0.85, 0.94 - lift), vec2<f32>(0.62, 0.38 * h_sc));
        let r_glow = exp(-r_r * r_r * 1.75);
        let r_deep = corona_col * 0.28;
        col += mix(r_deep, corona_col * 0.94, exp(-r_r * r_r * 3.6)) * r_glow * 0.42 * nw;

        // Wide foreground bottom mist crest (50%, 102%)
        let c_r = ellipse_r(uv, vec2<f32>(0.50 + sin(t * 0.15) * 0.04, 1.03 + lift * 0.6), vec2<f32>(0.84, 0.29 * h_sc));
        let c_glow = exp(-c_r * c_r * 1.9);
        col += rim_col * c_glow * 0.46 * nw;
    }

    // -----------------------------------------------------------------------
    // Layer 4: Exact Stitch Astronomical 4-Point Flares & Subtle Stardust
    // -----------------------------------------------------------------------
    let s1_drift = vec2<f32>(sin(t * 0.19) * 0.008, cos(t * 0.15) * 0.006);
    let s2_drift = vec2<f32>(cos(t * 0.17 + 1.2) * 0.007, sin(t * 0.14 + 0.5) * 0.005);
    let s1_p = (u.star1.xy + s1_drift - 0.5) * norm_scale;
    let s2_p = (u.star2.xy + s2_drift - 0.5) * norm_scale;
    let star_white = vec3<f32>(1.000, 0.992, 0.969); // #FFFDF7

    col += mix(star_white, corona_col, 0.16) * stitch_starburst(p_norm, s1_p, u.star1.z, u.star1.w, t, 0.0);
    col += mix(star_white, accent_col, 0.22) * stitch_starburst(p_norm, s2_p, u.star2.z, u.star2.w, t, 2.1);

    // Sparse delicate stardust field matching Stitch `.stardust-field`
    let dust_uv = (uv + vec2<f32>(t * 0.0012, -t * 0.0008)) * vec2<f32>(86.0, 86.0);
    let dust_cell = floor(dust_uv);
    let dust_rnd = hash21(dust_cell);
    if dust_rnd > 0.994 {
        let f_uv = fract(dust_uv) - 0.5;
        let pt = smoothstep(0.18, 0.02, length(f_uv)) * (0.45 + 0.55 * sin(t * 1.9 + dust_rnd * 220.0));
        col += star_white * pt * 0.36;
    }

    // -----------------------------------------------------------------------
    // Layer 5: Subtle Tactile Analog Film Grain (matching Stitch feTurbulence)
    // -----------------------------------------------------------------------
    let g_static = hash21(in.pos.xy) - 0.5;
    let frame_q = floor(t * 6.0) * 1.37;
    let g_cinema = hash21(in.pos.xy + vec2<f32>(frame_q, frame_q * 0.71)) - 0.5;
    let grain = (g_static * 0.80 + g_cinema * 0.20) * grain_amp;
    col = clamp(col + vec3<f32>(grain), vec3<f32>(0.0), vec3<f32>(1.0));

    if u.frame_meta.y > 0.5 {
        col = vec3<f32>(to_linear(col.x), to_linear(col.y), to_linear(col.z));
    }

    return vec4<f32>(col, out_alpha);
}
