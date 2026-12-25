// @kompy name="Light Rays" category="Light" inputs=1
// @param point center = [0, -200] "Where the light comes from"
// @param float ray_length = 0.5 [0, 1] "Ray length"
// @param float strength = 0.8 [0, 4]
// @param float threshold = 0.6 [0, 1] "Only brighter parts cast rays"
// @param color tint = [1, 0.95, 0.85, 1]

void mainImage(out vec4 fragColor, in vec2 fragCoord) {
    vec2 uv = fragCoord / iResolution.xy;
    vec2 c = center / iResolution.xy;
    vec2 stride = (uv - c) * ray_length / 48.0;
    vec3 acc = vec3(0.0);
    float w = 1.0;
    vec2 p = uv;
    for (int i = 0; i < 48; i++) {
        p -= stride;
        vec3 s = texture(iChannel0, p).rgb;
        float l = dot(s, vec3(0.2126, 0.7152, 0.0722));
        acc += s * smoothstep(threshold, 1.0, l) * w;
        w *= 0.96;
    }
    vec4 src = texture(iChannel0, uv);
    fragColor = vec4(src.rgb + acc / 24.0 * strength * tint.rgb, src.a);
}
