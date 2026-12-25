// Passthrough: the export node renders exactly its input.
@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    if (!in_bounds(id)) { return; }
    store(id, textureLoad(in_source, vec2<i32>(id.xy), 0));
}
