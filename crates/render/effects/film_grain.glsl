// @kompy name="Film Grain" category="Stylize" inputs=1
// @param float grain = 0.08 [0, 1] "Grain strength"
// @param float vignette = 0.35 [0, 1] "Edge darkening"
// @param float grain_size = 1.5 [0.5, 8] "Grain size in pixels"
// @doc Animated film grain with a soft vignette; the grain changes every frame.

float hash(vec3 p) {
    p = fract(p * 0.1031);
    p += dot(p, p.yzx + 33.33);
    return fract((p.x + p.y) * p.z);
}

void mainImage(out vec4 fragColor, in vec2 fragCoord) {
    vec2 uv = fragCoord / iResolution.xy;
    vec4 src = texture(iChannel0, uv);
    float n = hash(vec3(floor(fragCoord / grain_size), float(iFrame))) - 0.5;
    vec2 q = uv - 0.5;
    float v = 1.0 - vignette * smoothstep(0.2, 0.85, length(q * vec2(iResolution.x / iResolution.y, 1.0)));
    fragColor = vec4((src.rgb + n * grain) * v, src.a);
}
