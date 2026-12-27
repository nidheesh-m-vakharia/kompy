// Stack compositing: out = fg + bg * (1 - fg.a), premultiplied.
// FORMAT is replaced with the working storage format by the host.
@group(0) @binding(0) var out_tex: texture_storage_2d<FORMAT, write>;
@group(0) @binding(1) var bg: texture_2d<f32>;
@group(0) @binding(2) var fg: texture_2d<f32>;

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = textureDimensions(out_tex);
    if (id.x >= size.x || id.y >= size.y) { return; }
    let p = vec2<i32>(id.xy);
    let f = textureLoad(fg, p, 0);
    textureStore(out_tex, p, f + textureLoad(bg, p, 0) * (1.0 - f.a));
}
