// in_media holds the decoded frame (straight alpha, encoded RGB).
// P.media_transfer: 0 sRGB, 1 BT.709, 2 linear (resolved by the host).
fn decode_srgb(c: vec3<f32>) -> vec3<f32> {
    return select(pow((c + 0.055) / 1.055, vec3<f32>(2.4)), c / 12.92, c <= vec3<f32>(0.04045));
}

fn decode_bt709(c: vec3<f32>) -> vec3<f32> {
    return select(pow((c + 0.099) / 1.099, vec3<f32>(1.0 / 0.45)), c / 4.5, c < vec3<f32>(0.081));
}

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    if (!in_bounds(id)) { return; }
    let src = vec2<f32>(textureDimensions(in_media));
    var s = P.size / src;
    if (P.fit == 0) { s = vec2<f32>(min(s.x, s.y)); }
    else if (P.fit == 1) { s = vec2<f32>(max(s.x, s.y)); }
    else if (P.fit == 3) { s = vec2<f32>(P.scale); }
    let p = (vec2<f32>(id.xy) + 0.5 - P.size * 0.5) / s + src * 0.5;
    if (any(p < vec2<f32>(0.0)) || any(p >= src)) { store(id, vec4<f32>(0.0)); return; }
    let c = textureSampleLevel(in_media, samp, p / src, 0.0);
    let e = clamp(c.rgb, vec3<f32>(0.0), vec3<f32>(1.0));
    var rgb = c.rgb;
    if (P.media_transfer == 0) { rgb = decode_srgb(e); }
    else if (P.media_transfer == 1) { rgb = decode_bt709(e); }
    store(id, vec4<f32>(rgb * c.a, c.a));
}
