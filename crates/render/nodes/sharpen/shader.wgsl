@compute @workgroup_size(8, 8)
fn blur_h(@builtin(global_invocation_id) id: vec3<u32>) {
    if (!in_bounds(id)) { return; }
    store(id, gaussian(in_source, uv_of(id), vec2<f32>(1.0, 0.0), P.radius * P.scale * 0.5));
}

@compute @workgroup_size(8, 8)
fn blur_v(@builtin(global_invocation_id) id: vec3<u32>) {
    if (!in_bounds(id)) { return; }
    store(id, gaussian(in_pass0, uv_of(id), vec2<f32>(0.0, 1.0), P.radius * P.scale * 0.5));
}

@compute @workgroup_size(8, 8)
fn combine(@builtin(global_invocation_id) id: vec3<u32>) {
    if (!in_bounds(id)) { return; }
    let p = vec2<i32>(id.xy);
    let s = textureLoad(in_source, p, 0);
    let b = textureLoad(in_pass1, p, 0);
    // Sharpen color only; keep alpha, and never go negative.
    store(id, vec4<f32>(max(s.rgb + (s.rgb - b.rgb) * P.amount, vec3<f32>(0.0)), s.a));
}
