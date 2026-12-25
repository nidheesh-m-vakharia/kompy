// in_media holds the decoded file, straight alpha, in its stored encoding.
// P.linear_source is set by the host from the colorspace param.
fn decode_srgb(c: vec3<f32>) -> vec3<f32> {
    let lo = c / 12.92;
    let hi = pow((c + 0.055) / 1.055, vec3<f32>(2.4));
    return select(hi, lo, c <= vec3<f32>(0.04045));
}

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    if (!in_bounds(id)) { return; }
    let src = vec2<f32>(textureDimensions(in_media));
    var s = P.size / src; // scale from source to frame pixels, per axis
    if (P.fit == 0) { s = vec2<f32>(min(s.x, s.y)); }
    else if (P.fit == 1) { s = vec2<f32>(max(s.x, s.y)); }
    else if (P.fit == 3) { s = vec2<f32>(P.scale); }
    let p = (vec2<f32>(id.xy) + 0.5 - P.size * 0.5) / s + src * 0.5;
    if (any(p < vec2<f32>(0.0)) || any(p >= src)) { store(id, vec4<f32>(0.0)); return; }
    var c = textureSampleLevel(in_media, samp, p / src, 0.0);
    var rgb = c.rgb;
    if (P.colorspace == 1 || (P.colorspace == 0 && P.media_is_linear == 0)) {
        rgb = decode_srgb(clamp(rgb, vec3<f32>(0.0), vec3<f32>(1.0)));
    }
    store(id, vec4<f32>(rgb * c.a, c.a));
}
