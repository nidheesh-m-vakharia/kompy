fn level(x: f32) -> f32 {
    let t = max((x - P.in_black) / max(P.in_white - P.in_black, 1e-6), 0.0);
    return mix(P.out_black, P.out_white, pow(t, 1.0 / P.gamma));
}

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    if (!in_bounds(id)) { return; }
    var s = unpremul(textureLoad(in_source, vec2<i32>(id.xy), 0));
    switch P.channel {
        case 0: { s = vec4<f32>(level(s.r), level(s.g), level(s.b), s.a); }
        case 1: { s.r = level(s.r); }
        case 2: { s.g = level(s.g); }
        case 3: { s.b = level(s.b); }
        default: { s.a = clamp(level(s.a), 0.0, 1.0); }
    }
    store(id, premul(s));
}
