// Inverse mapping in project pixels; sampling outside the frame is transparent.
@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    if (!in_bounds(id)) { return; }
    let frame = P.size / P.scale;
    let p = proj_px(id);
    let c = frame * 0.5 + P.center;
    let d = p - c;
    let r = length(d);
    let ph = radians(P.phase);
    let tau = 6.2831853;
    var src = p;
    switch P.mode {
        case 1: {
            let t = clamp(1.0 - r / P.radius, 0.0, 1.0);
            let a = radians(P.amount) * t * t;
            let ca = cos(a);
            let sa = sin(a);
            src = c + vec2<f32>(ca * d.x - sa * d.y, sa * d.x + ca * d.y);
        }
        case 2: {
            if (r < P.radius && r > 0.0) {
                let t = r / P.radius;
                let k = pow(t, 1.0 + clamp(P.amount, -0.95, 10.0)) / t;
                src = c + d * k;
            }
        }
        case 3: {
            if (r > 0.0) {
                let fall = clamp(1.0 - r / P.radius, 0.0, 1.0);
                let off = sin(r / P.radius * P.frequency * tau - ph) * P.amount * fall;
                src = p + d / r * off;
            }
        }
        default: {
            src = p + vec2<f32>(
                sin(p.y / frame.x * P.frequency * tau + ph),
                sin(p.x / frame.x * P.frequency * tau + ph),
            ) * P.amount;
        }
    }
    if (any(src < vec2<f32>(0.0)) || any(src >= frame)) { store(id, vec4<f32>(0.0)); return; }
    store(id, textureSampleLevel(in_source, samp, src / frame, 0.0));
}
