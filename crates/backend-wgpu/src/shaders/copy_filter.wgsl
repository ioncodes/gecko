struct Uniforms {
    src_rect: vec4<f32>,
    dst_size: vec2<f32>,
    gamma: f32,
    filter_mode: u32,
    force_opaque: u32,
    native_pixel_size: f32,
    clamp_y: vec2<f32>,
    filter_rows: vec3<u32>,
};

@group(0) @binding(0) var<uniform> u: Uniforms;

const COPY_SAMPLE_DIRECT: u32 = 0u;
const COPY_SAMPLE_HALF: u32 = 1u;
const COPY_SAMPLE_LINEAR: u32 = 2u;
const COPY_CHANNEL_MAX: u32 = 255u;
const COPY_FILTER_DIVISOR: u32 = 64u;
const COPY_FILTER_WRAP: u32 = 512u;

fn copy_sample_position(position: vec2<f32>, dimensions: vec2<u32>) -> vec2<f32> {
    let bounded = clamp(position, vec2<f32>(0.5), vec2<f32>(dimensions) - vec2<f32>(0.5));
    return vec2<f32>(bounded.x, clamp(bounded.y, u.clamp_y.x, u.clamp_y.y));
}

fn copy_row(position: vec2<f32>) -> vec4<f32> {
    if (u.filter_mode != COPY_SAMPLE_HALF) {
        return copy_sample(position);
    }
    let offset = u.native_pixel_size * 0.5;
    return (copy_sample(position + vec2<f32>(-offset, -offset)) +
            copy_sample(position + vec2<f32>(offset, -offset)) +
            copy_sample(position + vec2<f32>(-offset, offset)) +
            copy_sample(position + vec2<f32>(offset, offset))) * 0.25;
}

fn copy_rgb_bytes(color: vec4<f32>) -> vec3<u32> {
    return vec3<u32>(color.rgb * f32(COPY_CHANNEL_MAX));
}

fn filtered_copy(position: vec2<f32>) -> vec4<f32> {
    let source = u.src_rect.xy + position * u.src_rect.zw / u.dst_size;
    let center = copy_row(source);
    var total = copy_rgb_bytes(center) * u.filter_rows.y;
    if (u.filter_rows.x != 0u) {
        total += copy_rgb_bytes(copy_row(source - vec2<f32>(0.0, u.native_pixel_size))) * u.filter_rows.x;
    }
    if (u.filter_rows.z != 0u) {
        total += copy_rgb_bytes(copy_row(source + vec2<f32>(0.0, u.native_pixel_size))) * u.filter_rows.z;
    }
    let rgb = min((total / COPY_FILTER_DIVISOR) % COPY_FILTER_WRAP, vec3<u32>(COPY_CHANNEL_MAX));
    return vec4<f32>(vec3<f32>(rgb) / f32(COPY_CHANNEL_MAX), center.a);
}
