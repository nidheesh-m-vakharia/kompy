// Soft-knee threshold on luminance, then a separable blur, then add.
@compute @workgroup_size(8, 8)
fn extract(@builtin(global_invocation_id) id: vec3<u32>) {
    if (!in_bounds(id)) { return; }
    let c = textureLoad(in_source, vec2<i32>(id.xy), 0);
    let l = luma(c.rgb);
    let knee = max(P.threshold * 0.25, 1e-4);
    let w = smoothstep(P.threshold - knee, P.threshold + knee, l);
    store(id, vec4<f32>(c.rgb * w * P.tint.rgb, c.a * w));
}

@compute @workgroup_size(8, 8)
fn blur_h(@builtin(global_invocation_id) id: vec3<u32>) {
    if (!in_bounds(id)) { return; }
    store(id, gaussian(in_pass0, uv_of(id), vec2<f32>(1.0, 0.0), P.radius * P.scale * 0.5));
}

@compute @workgroup_size(8, 8)
fn blur_v(@builtin(global_invocation_id) id: vec3<u32>) {
    if (!in_bounds(id)) { return; }
    store(id, gaussian(in_pass1, uv_of(id), vec2<f32>(0.0, 1.0), P.radius * P.scale * 0.5));
}

@compute @workgroup_size(8, 8)
fn combine(@builtin(global_invocation_id) id: vec3<u32>) {
    if (!in_bounds(id)) { return; }
    let p = vec2<i32>(id.xy);
    let s = textureLoad(in_source, p, 0);
    let g = textureLoad(in_pass2, p, 0) * P.intensity;
    // Additive light; alpha grows like a screen so glow extends past edges.
    store(id, vec4<f32>(s.rgb + g.rgb, s.a + clamp(g.a, 0.0, 1.0) * (1.0 - s.a)));
}
