@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    if (!in_bounds(id)) { return; }
    let p = proj_px(id);
    let axis = P.end - P.start;
    var t: f32;
    if (P.mode == 1) {
        t = length(p - P.start) / max(length(axis), 1e-3);
    } else {
        t = dot(p - P.start, axis) / max(dot(axis, axis), 1e-6);
    }
    t = clamp(t, 0.0, 1.0);
    // Interpolate premultiplied so transparent ends fade without dark fringes.
    store(id, mix(premul(P.color_a), premul(P.color_b), t));
}
