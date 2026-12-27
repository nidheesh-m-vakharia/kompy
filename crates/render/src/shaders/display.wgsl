// Display transform: the working image (linear ACEScg, premultiplied) ->
// sRGB-encoded Rgba8Unorm, composited over a checkerboard so alpha is
// visible. Matches the sRGB still export; the color library is prepended.

@group(0) @binding(0) var src: texture_2d<f32>;

struct VsOut { @builtin(position) pos: vec4<f32> };

@vertex
fn vs(@builtin(vertex_index) i: u32) -> VsOut {
    let uv = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
    var out: VsOut;
    out.pos = vec4<f32>(uv * 2.0 - 1.0, 0.0, 1.0);
    return out;
}

fn encode_srgb(c: vec3<f32>) -> vec3<f32> {
    let x = clamp(c, vec3<f32>(0.0), vec3<f32>(1.0));
    let lo = x * 12.92;
    let hi = 1.055 * pow(x, vec3<f32>(1.0 / 2.4)) - 0.055;
    return select(hi, lo, x <= vec3<f32>(0.0031308));
}

@fragment
fn fs(in: VsOut) -> @location(0) vec4<f32> {
    let p = vec2<i32>(in.pos.xy);
    let c = textureLoad(src, p, 0);
    let check = select(0.18, 0.28, ((p.x / 16) + (p.y / 16)) % 2 == 0);
    // Premultiplied over: c + bg * (1 - a), all in linear light.
    let lin = work_to_rec709(c.rgb) + vec3<f32>(check) * (1.0 - c.a);
    return vec4<f32>(encode_srgb(lin), 1.0);
}
