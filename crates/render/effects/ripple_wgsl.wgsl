// @kompy name="Ripple (WGSL)" category="Distort" inputs=1
// @param point center = [0, 0]
// @param float amplitude = 8 [0, 100] "Displacement in pixels"
// @param float wavelength = 60 [4, 1000]
// @param float speed = 2 [-20, 20]
// @doc Circular ripples from a point. Written in WGSL to show that path.

fn main_image(frag_coord: vec2<f32>) -> vec4<f32> {
    let d = frag_coord - center;
    let r = length(d);
    let dir = select(d / max(r, 0.001), vec2<f32>(0.0), r < 0.001);
    let w = sin(r / wavelength * 6.2831853 - iTime * speed * 6.2831853);
    let p = frag_coord + dir * w * amplitude * exp(-r / (wavelength * 8.0));
    return textureSampleLevel(iChannel0, iSampler, p / iResolution.xy, 0.0);
}
