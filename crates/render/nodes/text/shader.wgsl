// in_media holds glyph coverage (alpha). P.anchor is the texture pixel that
// lands on P.position.
@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    if (!in_bounds(id)) { return; }
    let dims = vec2<f32>(textureDimensions(in_media));
    let p = vec2<f32>(id.xy) + 0.5;
    let t = p - (P.size * 0.5 + P.position * P.scale) + P.anchor;
    if (any(t < vec2<f32>(0.0)) || any(t >= dims)) { store(id, vec4<f32>(0.0)); return; }
    let cov = textureSampleLevel(in_media, samp, t / dims, 0.0).a;
    store(id, premul(P.color) * cov);
}
