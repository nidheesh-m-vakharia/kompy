// Motion blur accumulation: out = a * ka + b * kb, linear premultiplied.
// The output format token is replaced by the host (rgba16float/rgba32float).
struct K { ka: f32, kb: f32, _p0: f32, _p1: f32 };

@group(0) @binding(0) var a: texture_2d<f32>;
@group(0) @binding(1) var b: texture_2d<f32>;
@group(0) @binding(2) var dst: texture_storage_2d<FORMAT, write>;
@group(0) @binding(3) var<uniform> k: K;

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = textureDimensions(dst);
    if (id.x >= size.x || id.y >= size.y) { return; }
    let p = vec2<i32>(id.xy);
    textureStore(dst, p, textureLoad(a, p, 0) * k.ka + textureLoad(b, p, 0) * k.kb);
}
