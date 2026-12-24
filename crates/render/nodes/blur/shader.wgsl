// Separable gaussian. Uses bilinear taps between texel pairs to halve the
// number of samples.
fn blur_dir(id: vec3<u32>, src: texture_2d<f32>, dir: vec2<f32>) {
    if (!in_bounds(id)) { return; }
    let sigma = max(P.radius * P.scale * 0.5, 0.0001);
    let uv = uv_of(id);
    let texel = dir / P.size;
    if (sigma < 0.3) { store(id, textureSampleLevel(src, samp, uv, 0.0)); return; }
    let n = i32(ceil(sigma * 3.0));
    var sum = textureSampleLevel(src, samp, uv, 0.0);
    var wsum = 1.0;
    var i = 1;
    loop {
        if (i > n) { break; }
        let w0 = exp(-f32(i * i) / (2.0 * sigma * sigma));
        let w1 = exp(-f32((i + 1) * (i + 1)) / (2.0 * sigma * sigma));
        let w = w0 + w1;
        let off = (f32(i) * w0 + f32(i + 1) * w1) / w;
        sum += (textureSampleLevel(src, samp, uv + texel * off, 0.0)
              + textureSampleLevel(src, samp, uv - texel * off, 0.0)) * w;
        wsum += 2.0 * w;
        i += 2;
    }
    store(id, sum / wsum);
}

@compute @workgroup_size(8, 8)
fn blur_h(@builtin(global_invocation_id) id: vec3<u32>) { blur_dir(id, in_source, vec2<f32>(1.0, 0.0)); }

@compute @workgroup_size(8, 8)
fn blur_v(@builtin(global_invocation_id) id: vec3<u32>) { blur_dir(id, in_pass0, vec2<f32>(0.0, 1.0)); }
