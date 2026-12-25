fn pick(c: vec4<f32>, i: i32) -> f32 {
    switch i {
        case 0: { return c.r; }
        case 1: { return c.g; }
        case 2: { return c.b; }
        case 3: { return c.a; }
        case 4: { return 0.0; }
        default: { return 1.0; }
    }
}

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    if (!in_bounds(id)) { return; }
    let c = textureLoad(in_source, vec2<i32>(id.xy), 0);
    store(id, vec4<f32>(pick(c, P.red), pick(c, P.green), pick(c, P.blue), pick(c, P.alpha)));
}
