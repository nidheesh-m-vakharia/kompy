fn edge(d: f32, soft: f32) -> f32 {
    if (soft <= 0.0) { return select(0.0, 1.0, d >= 0.0); }
    return clamp(d / soft + 0.5, 0.0, 1.0);
}

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    if (!in_bounds(id)) { return; }
    let frame = P.size / P.scale;
    let p = proj_px(id);
    let soft = P.softness;
    let cov = edge(p.x - P.left, soft) * edge(frame.x - P.right - p.x, soft)
            * edge(p.y - P.top, soft) * edge(frame.y - P.bottom - p.y, soft);
    store(id, textureLoad(in_source, vec2<i32>(id.xy), 0) * cov);
}
