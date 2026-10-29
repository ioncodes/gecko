@group(0) @binding(1)
var efb_depth: texture_depth_multisampled_2d;

const Z24_SCALE: f32 = 16777216.0; // 2^24

fn copy_sample(pos: vec2<f32>) -> vec4<f32> {
    let source = copy_sample_position(pos, textureDimensions(efb_depth));
    let depth = 1.0 - textureLoad(efb_depth, vec2<i32>(source), 0);
    let z24 = min(u32(depth * Z24_SCALE), 0xFFFFFFu);
    let r = f32((z24 >> 16u) & 0xFFu) / 255.0;
    let g = f32((z24 >>  8u) & 0xFFu) / 255.0;
    let b = f32( z24         & 0xFFu) / 255.0;
    return vec4<f32>(r, g, b, 1.0);
}

fn fetch(pos: vec2<f32>) -> vec4<f32> {
    return filtered_copy(pos);
}
