// Luma mattes use the matte's premultiplied luminance, i.e. the matte as
// seen composited over black.
@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    if (!in_bounds(id)) { return; }
    let p = vec2<i32>(id.xy);
    let m = textureLoad(in_matte, p, 0);
    var k: f32;
    switch P.mode {
        case 1: { k = 1.0 - m.a; }
        case 2: { k = luma(m.rgb); }
        case 3: { k = 1.0 - luma(m.rgb); }
        default: { k = m.a; }
    }
    store(id, textureLoad(in_source, p, 0) * clamp(k, 0.0, 1.0));
}
