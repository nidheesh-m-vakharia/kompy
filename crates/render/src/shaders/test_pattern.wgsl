// Milestone 1 test pattern: an animated linear-light gradient with a soft,
// premultiplied disc, written by a compute shader into Rgba16Float.

struct Params { time: f32, width: f32, height: f32, _pad: f32 };

@group(0) @binding(0) var out_tex: texture_storage_2d<rgba16float, write>;
@group(0) @binding(1) var<uniform> params: Params;

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    if (f32(id.x) >= params.width || f32(id.y) >= params.height) { return; }
    let uv = vec2<f32>(f32(id.x) / params.width, f32(id.y) / params.height);
    let t = params.time;
    let bg = vec3<f32>(uv.x, uv.y, 0.5 + 0.5 * sin(t));
    let center = vec2<f32>(0.5 + 0.3 * cos(t), 0.5 + 0.3 * sin(t * 1.3));
    let d = distance(uv * vec2<f32>(params.width / params.height, 1.0),
                     center * vec2<f32>(params.width / params.height, 1.0));
    let a = 1.0 - smoothstep(0.15, 0.2, d);
    // Left half is opaque, right half fades to transparent so alpha shows.
    let bg_a = clamp(1.6 - uv.x * 1.6, 0.0, 1.0);
    let disc = vec4<f32>(vec3<f32>(1.0, 0.85, 0.3) * a, a);
    let base = vec4<f32>(bg * bg_a, bg_a);
    textureStore(out_tex, vec2<i32>(id.xy), disc + base * (1.0 - disc.a));
}
