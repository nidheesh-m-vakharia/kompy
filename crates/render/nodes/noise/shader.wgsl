// PCG-style integer hash -> uniform [0, 1).
fn hash(v: vec3<u32>) -> f32 {
    var x = v.x * 1664525u + v.y * 1013904223u + v.z * 2654435769u;
    x = x ^ (x >> 16u);
    x = x * 2246822519u;
    x = x ^ (x >> 13u);
    x = x * 3266489917u;
    x = x ^ (x >> 16u);
    return f32(x) / 4294967296.0;
}

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    if (!in_bounds(id)) { return; }
    let s = textureLoad(in_source, vec2<i32>(id.xy), 0);
    // Cells in project pixels, so grain looks the same at preview scale.
    let cell = vec2<u32>(max(floor(proj_px(id) / max(P.grain, 1.0)), vec2<f32>(0.0)));
    let t = u32(P.seed) * 7919u + select(0u, u32(P.frame) * 104729u, P.animated != 0);
    let n = vec3<f32>(
        hash(vec3<u32>(cell, t)),
        hash(vec3<u32>(cell, t + 1u)),
        hash(vec3<u32>(cell, t + 2u)),
    ) - 0.5;
    let g = select(n, vec3<f32>(n.x), P.monochrome != 0);
    store(id, vec4<f32>(max(s.rgb + g * P.amount * s.a, vec3<f32>(0.0)), s.a));
}
