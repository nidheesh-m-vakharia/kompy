// Background: the composited plate under the geometry.
@group(0) @binding(0) var bg_tex: texture_2d<f32>;
@group(0) @binding(1) var bg_samp: sampler;

struct BgOut { @builtin(position) clip: vec4<f32>, @location(0) uv: vec2<f32> };

@vertex
fn bg_vs(@builtin(vertex_index) idx: u32) -> BgOut {
    let uv = vec2<f32>(f32((idx << 1u) & 2u), f32(idx & 2u));
    var o: BgOut;
    o.clip = vec4<f32>(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, 0.0, 1.0);
    o.uv = uv;
    return o;
}

@fragment
fn bg_fs(i: BgOut) -> @location(0) vec4<f32> {
    return textureSampleLevel(bg_tex, bg_samp, i.uv, 0.0);
}
