// Shared mask/mix pass for maskable kinds:
// out = mix(original, effect, mix * mask_alpha), all premultiplied.
// FORMAT is replaced with the working storage format by the host.
struct Mix { amount: f32, has_mask: u32, _p0: u32, _p1: u32 };

@group(0) @binding(0) var out_tex: texture_storage_2d<FORMAT, write>;
@group(0) @binding(1) var<uniform> M: Mix;
@group(0) @binding(2) var original: texture_2d<f32>;
@group(0) @binding(3) var effect: texture_2d<f32>;
@group(0) @binding(4) var mask: texture_2d<f32>;

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = textureDimensions(out_tex);
    if (id.x >= size.x || id.y >= size.y) { return; }
    let p = vec2<i32>(id.xy);
    var t = M.amount;
    if (M.has_mask == 1u) { t *= clamp(textureLoad(mask, p, 0).a, 0.0, 1.0); }
    let a = textureLoad(original, p, 0);
    let b = textureLoad(effect, p, 0);
    textureStore(out_tex, p, a + (b - a) * t);
}
