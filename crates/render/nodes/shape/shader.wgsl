// Signed distance (project pixels, negative inside) to the shape, then
// analytic coverage for fill and a centered stroke.
const PI: f32 = 3.14159265;

// Rounded box, b = half size.
fn sd_box(p: vec2<f32>, b: vec2<f32>, r: f32) -> f32 {
    let rr = min(r, min(b.x, b.y));
    let q = abs(p) - b + rr;
    return length(max(q, vec2<f32>(0.0))) + min(max(q.x, q.y), 0.0) - rr;
}

// Ellipse (approximation that is exact on the boundary).
fn sd_ellipse(p: vec2<f32>, ab: vec2<f32>) -> f32 {
    let k0 = length(p / ab);
    let k1 = length(p / (ab * ab));
    if (k1 < 1e-6) { return -min(ab.x, ab.y); }
    return k0 * (k0 - 1.0) / k1;
}

// Vertex i of a regular polygon (n sides) or star (n points, 2n vertices),
// unit radius, first vertex at the top.
fn poly_vertex(i: i32, n: i32, star: bool, inner: f32) -> vec2<f32> {
    var count = n;
    var r = 1.0;
    if (star) {
        count = n * 2;
        if (i % 2 == 1) { r = inner; }
    }
    let a = -PI * 0.5 + 2.0 * PI * f32(i) / f32(count);
    return vec2<f32>(cos(a), sin(a)) * r;
}

// Distance to a closed polygon (even-odd sign), vertices scaled by `scl`.
fn sd_poly(p: vec2<f32>, n: i32, star: bool, inner: f32, scl: vec2<f32>) -> f32 {
    var count = n;
    if (star) { count = n * 2; }
    var d = 1e20;
    var s = 1.0;
    var vj = poly_vertex(count - 1, n, star, inner) * scl;
    for (var i = 0; i < count; i++) {
        let vi = poly_vertex(i, n, star, inner) * scl;
        let e = vj - vi;
        let w = p - vi;
        let b = w - e * clamp(dot(w, e) / max(dot(e, e), 1e-12), 0.0, 1.0);
        d = min(d, dot(b, b));
        let c1 = p.y >= vi.y;
        let c2 = p.y < vj.y;
        let c3 = e.x * w.y > e.y * w.x;
        if ((c1 && c2 && c3) || (!c1 && !c2 && !c3)) { s = -s; }
        vj = vi;
    }
    return s * sqrt(d);
}

// Distance to the flattened path in SEG (absolute, relative to frame center).
fn sd_path(p: vec2<f32>) -> f32 {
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
    if (P.seg_count == 0) { return 1e20; }
    return s * sqrt(d);
}

fn rotate(p: vec2<f32>, deg: f32) -> vec2<f32> {
    let a = -deg * PI / 180.0;
    let c = cos(a);
    let s = sin(a);
    return vec2<f32>(c * p.x - s * p.y, s * p.x + c * p.y);
}

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    if (!in_bounds(id)) { return; }
    // Pixel center in project pixels relative to the frame center.
    let q = (vec2<f32>(id.xy) + 0.5 - P.size * 0.5) / P.scale;
    var d: f32;
    if (P.shape == 4) {
        d = sd_path(q);
    } else {
        let lp = rotate(q - P.position, P.rotation);
        let hs = max(abs(P.dimensions) * 0.5, vec2<f32>(1e-3));
        switch P.shape {
            case 1: { d = sd_ellipse(lp, hs); }
            case 2: { d = sd_poly(lp, max(P.sides, 3), false, 0.0, hs); }
            case 3: { d = sd_poly(lp, max(P.sides, 3), true, clamp(P.inner_radius, 0.0, 1.0), hs); }
            default: { d = sd_box(lp, hs, P.corner_radius); }
        }
    }
    let dpx = d * P.scale;
    var fill_cov = 0.0;
    if (P.fill != 0) { fill_cov = clamp(0.5 - dpx, 0.0, 1.0); }
    var stroke_cov = 0.0;
    if (P.stroke != 0 && P.stroke_width > 0.0) {
        stroke_cov = clamp(0.5 - (abs(dpx) - P.stroke_width * P.scale * 0.5), 0.0, 1.0);
    }
    let f = premul(P.fill_color) * fill_cov;
    let s = premul(P.stroke_color) * stroke_cov;
    store(id, s + f * (1.0 - s.a));
}
