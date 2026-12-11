@group(0) @binding(1) var efb_color: texture_2d<f32>;
@group(0) @binding(2) var efb_color_sampler: sampler;

fn copy_sample(position: vec2<f32>) -> vec4<f32> {
    let dimensions = textureDimensions(efb_color);
    let source = copy_sample_position(position, dimensions);
    if (u.filter_mode == COPY_SAMPLE_LINEAR) {
        return textureSampleLevel(efb_color, efb_color_sampler, source / vec2<f32>(dimensions), 0.0);
    }
    return textureLoad(efb_color, vec2<i32>(source), 0);
}
