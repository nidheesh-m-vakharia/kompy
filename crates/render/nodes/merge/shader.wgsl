// Mode indexes follow the manifest's option order.
fn unpre(c: vec4<f32>) -> vec3<f32> { return select(c.rgb / c.a, vec3<f32>(0.0), c.a <= 0.0); }

fn soft_light_ch(b: f32, s: f32) -> f32 {
    if (s <= 0.5) { return b - (1.0 - 2.0 * s) * b * (1.0 - b); }
    let d = select(sqrt(b), ((16.0 * b - 12.0) * b + 4.0) * b, b <= 0.25);
    return b + (2.0 * s - 1.0) * (d - b);
}

fn blend(m: i32, b: vec3<f32>, s: vec3<f32>) -> vec3<f32> {
    switch m {
        case 2: { return b * s; }
        case 3: { return b + s - b * s; }
        case 4: { return select(1.0 - 2.0 * (1.0 - b) * (1.0 - s), 2.0 * b * s, b <= vec3<f32>(0.5)); }
        case 5: { return min(b, s); }
        case 6: { return max(b, s); }
        case 7: { return abs(b - s); }
        case 14: { return vec3<f32>(soft_light_ch(b.r, s.r), soft_light_ch(b.g, s.g), soft_light_ch(b.b, s.b)); }
        case 15: { return select(1.0 - 2.0 * (1.0 - b) * (1.0 - s), 2.0 * b * s, s <= vec3<f32>(0.5)); }
        case 16: { return select(min(vec3<f32>(1.0), b / max(1.0 - s, vec3<f32>(1e-6))), vec3<f32>(0.0), b <= vec3<f32>(0.0)); }
        case 17: { return select(1.0 - min(vec3<f32>(1.0), (1.0 - b) / max(s, vec3<f32>(1e-6))), vec3<f32>(1.0), b >= vec3<f32>(1.0)); }
        default: { return s; }
    }
}

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    if (!in_bounds(id)) { return; }
    let p = vec2<i32>(id.xy);
    let bg = textureLoad(in_background, p, 0);
    let fg = textureLoad(in_foreground, p, 0) * P.opacity;
    var o: vec4<f32>;
    switch P.mode {
        case 0: { o = fg + bg * (1.0 - fg.a); }
        case 1: { o = fg + bg; }
        case 8: { o = vec4<f32>(bg.rgb - fg.rgb, bg.a + fg.a - bg.a * fg.a); }
        case 9: { o = bg + fg * (1.0 - bg.a); }
        case 10: { o = fg * bg.a; }
        case 11: { o = fg * (1.0 - bg.a); }
        case 12: { o = vec4<f32>(fg.rgb * bg.a + bg.rgb * (1.0 - fg.a), bg.a); }
        case 13: { o = fg * (1.0 - bg.a) + bg * (1.0 - fg.a); }
        default: {
            // W3C separable blend with source-over: co = cs(1-ab) + cb(1-as) + as*ab*B(Cb, Cs)
            let mixed = blend(P.mode, unpre(bg), unpre(fg));
            let rgb = fg.rgb * (1.0 - bg.a) + bg.rgb * (1.0 - fg.a) + fg.a * bg.a * mixed;
            o = vec4<f32>(rgb, fg.a + bg.a * (1.0 - fg.a));
        }
    }
    store(id, o);
}
