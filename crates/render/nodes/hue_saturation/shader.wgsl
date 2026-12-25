// Hue: Rodrigues rotation about (1,1,1)/sqrt(3).
fn rotate_hue(c: vec3<f32>, deg: f32) -> vec3<f32> {
    let a = radians(deg);
    let k = vec3<f32>(0.57735027);
    let ca = cos(a);
    return c * ca + cross(k, c) * sin(a) + k * dot(k, c) * (1.0 - ca);
}

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    if (!in_bounds(id)) { return; }
    let s = unpremul(textureLoad(in_source, vec2<i32>(id.xy), 0));
    var c = rotate_hue(s.rgb, P.hue);
    let l = luma(c);
    c = max(vec3<f32>(l) + (c - vec3<f32>(l)) * P.saturation, vec3<f32>(0.0));
    if (P.lightness >= 0.0) { c = mix(c, vec3<f32>(1.0), P.lightness); }
    else { c = c * (1.0 + P.lightness); }
    store(id, premul(vec4<f32>(c, s.a)));
}
