struct GradientVertexInput {
    @location(0) v_pos: vec2<f32>,
    @location(1) @interpolate(flat) colors_1: vec4<u32>,
    @location(2) @interpolate(flat) colors_2: vec4<u32>,
    @location(3) @interpolate(flat) colors_3: vec4<u32>,
    @location(4) @interpolate(flat) colors_4: vec4<u32>,
    @location(5) @interpolate(flat) offsets: vec4<u32>,
    @location(6) direction: vec4<f32>,
}

struct GradientVertexOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) raw_position: vec2<f32>,
    @location(1) @interpolate(flat) colors_1: vec4<u32>,
    @location(2) @interpolate(flat) colors_2: vec4<u32>,
    @location(3) @interpolate(flat) colors_3: vec4<u32>,
    @location(4) @interpolate(flat) colors_4: vec4<u32>,
    @location(5) @interpolate(flat) offsets: vec4<u32>,
    @location(6) direction: vec4<f32>,
}

@vertex
fn gradient_vs_main(input: GradientVertexInput) -> GradientVertexOutput {
    var output: GradientVertexOutput;

    output.position = globals.transform * vec4<f32>(input.v_pos, 0.0, 1.0);
    output.raw_position = input.v_pos;
    output.colors_1 = input.colors_1;
    output.colors_2 = input.colors_2;
    output.colors_3 = input.colors_3;
    output.colors_4 = input.colors_4;
    output.offsets = input.offsets;
    output.direction = input.direction;

    return output;
}

fn eval_segment_factor(coord_offset: f32, curr_offset: f32, next_offset: f32) -> f32 {
    let span = max(next_offset - curr_offset, 1e-5);
    let t = clamp((coord_offset - curr_offset) / span, 0.0, 1.0);
    return t * t * (3.0 - 2.0 * t);
}

/// Returns the current interpolated color with a max 8-stop gradient
fn gradient(
    raw_position: vec2<f32>,
    direction: vec4<f32>,
    colors: array<vec4<f32>, 8>,
    offsets: array<f32, 8>,
    last_index: i32
) -> vec4<f32> {
    let start = direction.xy;
    let end = direction.zw;

    let v1 = end - start;
    let v2 = raw_position - start;
    let v1_len_sq = dot(v1, v1);

    // Store as vars for final stop lookup when clamping >= last_index.
    var colors_arr = colors;
    var offsets_arr = offsets;

    var color: vec4<f32> = colors[0];
    let noise_granularity: f32 = 0.3/255.0;

    if (last_index > 0 && v1_len_sq > 1e-6) {
        let coord_offset = dot(v2, v1) / v1_len_sq;
        let clamped_last = min(last_index, 7);

        if (coord_offset <= offsets[0]) {
            color = colors[0];
        } else if (coord_offset >= offsets_arr[clamped_last]) {
            color = colors_arr[clamped_last];
        } else {
            if (0 < clamped_last && offsets[0] <= coord_offset && coord_offset <= offsets[1]) {
                color = interpolate_color(colors[0], colors[1], eval_segment_factor(coord_offset, offsets[0], offsets[1]));
            }
            if (1 < clamped_last && offsets[1] <= coord_offset && coord_offset <= offsets[2]) {
                color = interpolate_color(colors[1], colors[2], eval_segment_factor(coord_offset, offsets[1], offsets[2]));
            }
            if (2 < clamped_last && offsets[2] <= coord_offset && coord_offset <= offsets[3]) {
                color = interpolate_color(colors[2], colors[3], eval_segment_factor(coord_offset, offsets[2], offsets[3]));
            }
            if (3 < clamped_last && offsets[3] <= coord_offset && coord_offset <= offsets[4]) {
                color = interpolate_color(colors[3], colors[4], eval_segment_factor(coord_offset, offsets[3], offsets[4]));
            }
            if (4 < clamped_last && offsets[4] <= coord_offset && coord_offset <= offsets[5]) {
                color = interpolate_color(colors[4], colors[5], eval_segment_factor(coord_offset, offsets[4], offsets[5]));
            }
            if (5 < clamped_last && offsets[5] <= coord_offset && coord_offset <= offsets[6]) {
                color = interpolate_color(colors[5], colors[6], eval_segment_factor(coord_offset, offsets[5], offsets[6]));
            }
            if (6 < clamped_last && offsets[6] <= coord_offset && coord_offset <= offsets[7]) {
                color = interpolate_color(colors[6], colors[7], eval_segment_factor(coord_offset, offsets[6], offsets[7]));
            }
        }
    }

    let dither = mix(-noise_granularity, noise_granularity, random(raw_position));
    let alpha = clamp(color.a, 0.0, 1.0);
    return vec4<f32>(
        clamp(color.rgb + vec3<f32>(dither), vec3<f32>(0.0), vec3<f32>(alpha)),
        alpha
    );
}

@fragment
fn gradient_fs_main(input: GradientVertexOutput) -> @location(0) vec4<f32> {
    let colors = array<vec4<f32>, 8>(
        unpack_color(input.colors_1.xy),
        unpack_color(input.colors_1.zw),
        unpack_color(input.colors_2.xy),
        unpack_color(input.colors_2.zw),
        unpack_color(input.colors_3.xy),
        unpack_color(input.colors_3.zw),
        unpack_color(input.colors_4.xy),
        unpack_color(input.colors_4.zw),
    );

    let offsets_1: vec4<f32> = unpack_u32(input.offsets.xy);
    let offsets_2: vec4<f32> = unpack_u32(input.offsets.zw);

    var offsets = array<f32, 8>(
        offsets_1.x,
        offsets_1.y,
        offsets_1.z,
        offsets_1.w,
        offsets_2.x,
        offsets_2.y,
        offsets_2.z,
        offsets_2.w,
    );

    var last_index = 7;
    for (var i: i32 = 0; i <= 7; i++) {
        if (offsets[i] >= 1.0) {
            last_index = i;
            break;
        }
    }

    return gradient(input.raw_position, input.direction, colors, offsets, last_index);
}

fn random(coords: vec2<f32>) -> f32 {
    return fract(sin(dot(coords, vec2(12.9898,78.233))) * 43758.5453);
}
