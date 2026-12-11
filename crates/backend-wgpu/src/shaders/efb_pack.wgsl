fn fetch(pos: vec2<f32>) -> vec4<f32> {
    let color = filtered_copy(pos);
    return vec4<f32>(color.rgb, select(color.a, 1.0, u.force_opaque != 0u));
}
