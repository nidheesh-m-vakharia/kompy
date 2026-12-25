@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    if (!in_bounds(id)) { return; }
    let s = unpremul(textureLoad(in_source, vec2<i32>(id.xy), 0));
    var c = max(s.rgb * exp2(P.exposure) + P.offset, vec3<f32>(0.0));
    let pivot = 0.18;
    c = pivot * pow(c / pivot, vec3<f32>(P.contrast));
    c = pow(c, vec3<f32>(1.0 / P.gamma));
    store(id, premul(vec4<f32>(c, s.a)));
}
