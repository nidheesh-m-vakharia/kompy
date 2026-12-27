// Output transform for export and readback: the working image (linear
// ACEScg, premultiplied) -> the encoding a file wants. The color library
// (crate::color) is prepended. Runs on the GPU so the CPU only packs bytes.
// mode 0: working space as is (EXR); 1: sRGB (stills); 2: Rec.709 with the
// BT.1886 gamma 2.4 (video), so a reference display shows what the viewer
// shows.
struct Out { mode: u32, straight: u32, _p0: u32, _p1: u32 };

@group(0) @binding(0) var src: texture_2d<f32>;
@group(0) @binding(1) var dst: texture_storage_2d<rgba32float, write>;
@group(0) @binding(2) var<uniform> O: Out;

fn encode_srgb(c: vec3<f32>) -> vec3<f32> {
    let x = clamp(c, vec3<f32>(0.0), vec3<f32>(1.0));
    return select(1.055 * pow(x, vec3<f32>(1.0 / 2.4)) - 0.055, x * 12.92, x <= vec3<f32>(0.0031308));
}

fn encode_gamma24(c: vec3<f32>) -> vec3<f32> {
    return pow(clamp(c, vec3<f32>(0.0), vec3<f32>(1.0)), vec3<f32>(1.0 / 2.4));
}

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = textureDimensions(src);
    if (id.x >= size.x || id.y >= size.y) { return; }
    let c = textureLoad(src, vec2<i32>(id.xy), 0);
    var rgb = c.rgb;
    if (O.straight == 1u) { rgb = select(rgb / c.a, vec3<f32>(0.0), c.a <= 0.0); }
    if (O.mode == 1u) { rgb = encode_srgb(work_to_rec709(rgb)); }
    else if (O.mode == 2u) { rgb = encode_gamma24(work_to_rec709(rgb)); }
    textureStore(dst, vec2<i32>(id.xy), vec4<f32>(rgb, c.a));
}
