// Distance to the flattened path in SEG (even-odd sign).
fn sd_path(p: vec2<f32>) -> f32 {
    if (P.seg_count == 0) { return 1e20; }
    var d = 1e20;
    var s = 1.0;
    for (var i = 0; i < P.seg_count; i++) {
        let sg = SEG[i];
        let vi = sg.xy;
        let vj = sg.zw;
        let e = vj - vi;
        let w = p - vi;
        let b = w - e * clamp(dot(w, e) / max(dot(e, e), 1e-12), 0.0, 1.0);
        d = min(d, dot(b, b));
        let c1 = p.y >= vi.y;
        let c2 = p.y < vj.y;
        let c3 = e.x * w.y > e.y * w.x;
        if ((c1 && c2 && c3) || (!c1 && !c2 && !c3)) { s = -s; }
    }
    return s * sqrt(d);
}

fn mask_out(id: vec3<u32>, d: f32) {
    let dpx = (d - P.expansion) * P.scale;
    let f = max(P.feather * P.scale, 1.0);
    var a = clamp(0.5 - dpx / f, 0.0, 1.0);
    if (P.invert != 0) { a = 1.0 - a; }
    a *= P.opacity;
    if (P.chain != 0) {
        let prev = textureLoad(in_mask, vec2<i32>(id.xy), 0).a;
        switch P.mode {
            case 1: { a = prev * (1.0 - a); }
            case 2: { a = prev * a; }
            case 3: { a = abs(prev - a); }
            default: { a = prev + a - prev * a; }
        }
    }
    store(id, vec4<f32>(a));
}

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    if (!in_bounds(id)) { return; }
    let q = (vec2<f32>(id.xy) + 0.5 - P.size * 0.5) / P.scale;
    mask_out(id, sd_path(q));
}
