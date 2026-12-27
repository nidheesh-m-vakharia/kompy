// in_media holds the posed character sheet, straight alpha, sRGB-encoded.
@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    if (!in_bounds(id)) { return; }
    let dims = vec2<f32>(textureDimensions(in_media));
    let p = vec2<f32>(id.xy) + 0.5;
    let t = p - (P.size * 0.5 + P.position * P.scale) + dims * 0.5;
    if (any(t < vec2<f32>(0.0)) || any(t >= dims)) { store(id, vec4<f32>(0.0)); return; }
    let c = textureSampleLevel(in_media, samp, t / dims, 0.0);
    store(id, vec4<f32>(srgb_to_work(c.rgb) * c.a, c.a));
}
