// in_media holds the posed character sheet, straight alpha, sRGB-encoded.
fn decode_srgb(c: vec3<f32>) -> vec3<f32> {
    return select(pow((c + 0.055) / 1.055, vec3<f32>(2.4)), c / 12.92, c <= vec3<f32>(0.04045));
}

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    if (!in_bounds(id)) { return; }
    let dims = vec2<f32>(textureDimensions(in_media));
    let p = vec2<f32>(id.xy) + 0.5;
    let t = p - (P.size * 0.5 + P.position * P.scale) + dims * 0.5;
    if (any(t < vec2<f32>(0.0)) || any(t >= dims)) { store(id, vec4<f32>(0.0)); return; }
    let c = textureSampleLevel(in_media, samp, t / dims, 0.0);
    store(id, vec4<f32>(decode_srgb(clamp(c.rgb, vec3<f32>(0.0), vec3<f32>(1.0))) * c.a, c.a));
}
