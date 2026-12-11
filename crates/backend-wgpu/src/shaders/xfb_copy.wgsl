struct VsOut {
    @builtin(position) position: vec4<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) vi: u32) -> VsOut {
    let uv = vec2<f32>(f32((vi << 1u) & 2u), f32(vi & 2u));
    var out: VsOut;
    out.position = vec4<f32>(uv * 2.0 - 1.0, 0.0, 1.0);
    return out;
}

@fragment
fn fs_main(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    var color = filtered_copy(position.xy);
    if (abs(u.gamma - 1.0) > 0.001) {
        color = vec4<f32>(pow(max(color.rgb, vec3<f32>(0.0)), vec3<f32>(u.gamma)), color.a);
    }
    return color;
}
