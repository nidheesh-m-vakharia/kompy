@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    if (!in_bounds(id)) { return; }
    let s = unpremul(textureLoad(in_source, vec2<i32>(id.xy), 0));
    var rgb = s.rgb;
    var a = s.a;
    if (P.channels != 2) { rgb = 1.0 - clamp(rgb, vec3<f32>(0.0), vec3<f32>(1.0)); }
    if (P.channels != 0) { a = 1.0 - a; }
    store(id, vec4<f32>(rgb * a, a));
}
