// Monotone cubic (Fritsch-Carlson) through 4 points sorted by x. Values
// outside [x0, x3] extend linearly with the end slopes, so HDR survives.
fn curve(p0: vec2<f32>, p1: vec2<f32>, p2: vec2<f32>, p3: vec2<f32>, x: f32) -> f32 {
    var xs = array<f32, 4>(p0.x, p1.x, p2.x, p3.x);
    var ys = array<f32, 4>(p0.y, p1.y, p2.y, p3.y);
    var d: array<f32, 3>;
    for (var i = 0; i < 3; i++) {
        d[i] = (ys[i + 1] - ys[i]) / max(xs[i + 1] - xs[i], 1e-6);
    }
    var m: array<f32, 4>;
    m[0] = d[0];
    m[3] = d[2];
    for (var i = 1; i < 3; i++) {
        m[i] = select((d[i - 1] + d[i]) * 0.5, 0.0, d[i - 1] * d[i] <= 0.0);
    }
    for (var i = 0; i < 3; i++) {
        if (abs(d[i]) < 1e-6) {
            m[i] = 0.0;
            m[i + 1] = 0.0;
        } else {
            let a = m[i] / d[i];
            let b = m[i + 1] / d[i];
            let h = a * a + b * b;
            if (h > 9.0) {
                let t = 3.0 / sqrt(h);
                m[i] = t * a * d[i];
                m[i + 1] = t * b * d[i];
            }
        }
    }
    if (x <= xs[0]) { return ys[0] + (x - xs[0]) * m[0]; }
    if (x >= xs[3]) { return ys[3] + (x - xs[3]) * m[3]; }
    var k = 0;
    if (x > xs[1]) { k = 1; }
    if (x > xs[2]) { k = 2; }
    let h = max(xs[k + 1] - xs[k], 1e-6);
    let t = (x - xs[k]) / h;
    let t2 = t * t;
    let t3 = t2 * t;
    return (2.0 * t3 - 3.0 * t2 + 1.0) * ys[k] + (t3 - 2.0 * t2 + t) * h * m[k]
         + (-2.0 * t3 + 3.0 * t2) * ys[k + 1] + (t3 - t2) * h * m[k + 1];
}

fn master(x: f32) -> f32 { return curve(P.master_0, P.master_1, P.master_2, P.master_3, x); }

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    if (!in_bounds(id)) { return; }
    let s = unpremul(textureLoad(in_source, vec2<i32>(id.xy), 0));
    let r = curve(P.red_0, P.red_1, P.red_2, P.red_3, master(s.r));
    let g = curve(P.green_0, P.green_1, P.green_2, P.green_3, master(s.g));
    let b = curve(P.blue_0, P.blue_1, P.blue_2, P.blue_3, master(s.b));
    store(id, premul(vec4<f32>(r, g, b, s.a)));
}
