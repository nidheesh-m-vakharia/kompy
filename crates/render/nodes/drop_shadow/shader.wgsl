@compute @workgroup_size(8, 8)
fn shadow(@builtin(global_invocation_id) id: vec3<u32>) {
    if (!in_bounds(id)) { return; }
    let uv = uv_of(id) - P.offset * P.scale / P.size;
    var a = 0.0;
    if (all(uv >= vec2<f32>(0.0)) && all(uv <= vec2<f32>(1.0))) {
        a = textureSampleLevel(in_source, samp, uv, 0.0).a;
    }
    let k = a * P.opacity * P.color.a;
    store(id, vec4<f32>(P.color.rgb * k, k));
}

@compute @workgroup_size(8, 8)
fn blur_h(@builtin(global_invocation_id) id: vec3<u32>) {
    if (!in_bounds(id)) { return; }
    store(id, gaussian(in_pass0, uv_of(id), vec2<f32>(1.0, 0.0), P.blur * P.scale * 0.5));
}

@compute @workgroup_size(8, 8)
fn blur_v(@builtin(global_invocation_id) id: vec3<u32>) {
    if (!in_bounds(id)) { return; }
    store(id, gaussian(in_pass1, uv_of(id), vec2<f32>(0.0, 1.0), P.blur * P.scale * 0.5));
}

@compute @workgroup_size(8, 8)
fn combine(@builtin(global_invocation_id) id: vec3<u32>) {
    if (!in_bounds(id)) { return; }
    let p = vec2<i32>(id.xy);
    let s = textureLoad(in_source, p, 0);
    let sh = textureLoad(in_pass2, p, 0);
    store(id, s + sh * (1.0 - s.a));
}
