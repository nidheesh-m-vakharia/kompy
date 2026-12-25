// Inverse mapping: for each output pixel find where it came from.
// Forward: out = c + t + R * S * (in - c), with c = frame center + anchor.
@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    if (!in_bounds(id)) { return; }
    let frame = P.size / P.scale;
    let c = frame * 0.5 + P.anchor;
    let q = proj_px(id) - c - P.translate;
    let a = radians(P.rotate);
    let ca = cos(a);
    let sa = sin(a);
    let r = vec2<f32>(ca * q.x + sa * q.y, -sa * q.x + ca * q.y);
    let s = select(P.scale_xy, vec2<f32>(1e-6), abs(P.scale_xy) < vec2<f32>(1e-6));
    let src = r / s + c;
    if (any(src < vec2<f32>(0.0)) || any(src >= frame)) { store(id, vec4<f32>(0.0)); return; }
    if (P.filtering == 1) {
        let texel = vec2<i32>(floor(src * P.scale));
        store(id, textureLoad(in_source, texel, 0));
    } else {
        store(id, textureSampleLevel(in_source, samp, src / frame, 0.0));
    }
}
