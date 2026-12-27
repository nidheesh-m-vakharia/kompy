// in_media holds the decoded frame (straight alpha, encoded RGB), or its
// smaller proxy; P.media_size is the original's size, so both land in the
// same place. The host resolves the color space into P.media_transfer /
// P.media_gamut.

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    if (!in_bounds(id)) { return; }
    let src = P.media_size;
    var s = P.size / src;
    if (P.fit == 0) { s = vec2<f32>(min(s.x, s.y)); }
    else if (P.fit == 1) { s = vec2<f32>(max(s.x, s.y)); }
    else if (P.fit == 3) { s = vec2<f32>(P.scale); }
    let p = (vec2<f32>(id.xy) + 0.5 - P.size * 0.5) / s + src * 0.5;
    if (any(p < vec2<f32>(0.0)) || any(p >= src)) { store(id, vec4<f32>(0.0)); return; }
    let c = textureSampleLevel(in_media, samp, p / src, 0.0);
    let rgb = to_work(c.rgb, P.media_transfer, P.media_gamut);
    store(id, vec4<f32>(rgb * c.a, c.a));
}
