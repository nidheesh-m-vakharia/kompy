// Chroma = color minus its luma, normalized by brightness so shadows and
// highlights of the screen key alike.
fn chroma(c: vec3<f32>) -> vec3<f32> {
    let l = luma(c);
    return (c - vec3<f32>(l)) / max(l + 0.05, 0.05);
}

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    if (!in_bounds(id)) { return; }
    let s = unpremul(textureLoad(in_source, vec2<i32>(id.xy), 0));
    let d = distance(chroma(s.rgb), chroma(P.key.rgb));
    let scale = max(length(chroma(P.key.rgb)), 1e-3);
    let k = smoothstep(P.tolerance, P.tolerance + P.softness + 1e-4, d / scale);
    // Spill: clamp the key's dominant channel to the max of the other two.
    var c = s.rgb;
    let key = P.key.rgb;
    if (key.g >= key.r && key.g >= key.b) { c.g = mix(c.g, min(c.g, max(c.r, c.b)), P.spill); }
    else if (key.b >= key.r) { c.b = mix(c.b, min(c.b, max(c.r, c.g)), P.spill); }
    else { c.r = mix(c.r, min(c.r, max(c.g, c.b)), P.spill); }
    store(id, premul(vec4<f32>(c, s.a * k)));
}
