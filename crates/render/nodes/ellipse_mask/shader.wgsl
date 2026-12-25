const PI: f32 = 3.14159265;

// Ellipse distance: first-order approximation, exact on the boundary and
// close nearby (accurate enough for feathering).
fn sd_ellipse(p: vec2<f32>, ab: vec2<f32>) -> f32 {
    let k0 = length(p / ab);
    let k1 = length(p / (ab * ab));
    if (k1 < 1e-6) { return -min(ab.x, ab.y); }
    return k0 * (k0 - 1.0) / k1;
}

fn rotate(p: vec2<f32>, deg: f32) -> vec2<f32> {
    let a = -deg * PI / 180.0;
    return vec2<f32>(cos(a) * p.x - sin(a) * p.y, sin(a) * p.x + cos(a) * p.y);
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
    let lp = rotate(q - P.position, P.rotation);
    mask_out(id, sd_ellipse(lp, max(abs(P.dimensions) * 0.5, vec2<f32>(1e-3))));
}
