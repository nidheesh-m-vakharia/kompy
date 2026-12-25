// @kompy name="Gradient Noise" category="Generate" inputs=0
// @param float noise_scale = 3 [0.1, 40] "Noise features across the height"
// @param float speed = 0.2 [0, 5] "Drift per second"
// @param int octaves = 5 [1, 8]
// @param color color_a = [0.02, 0.02, 0.03, 1]
// @param color color_b = [0.8, 0.8, 0.85, 1]
// @doc Animated fractal noise between two colors; a background or a texture.

vec2 grad(vec2 p) {
    float h = fract(sin(dot(p, vec2(127.1, 311.7))) * 43758.5453) * 6.2831853;
    return vec2(cos(h), sin(h));
}

float noise(vec2 p) {
    vec2 i = floor(p);
    vec2 f = fract(p);
    vec2 u = f * f * (3.0 - 2.0 * f);
    float a = dot(grad(i), f);
    float b = dot(grad(i + vec2(1.0, 0.0)), f - vec2(1.0, 0.0));
    float c = dot(grad(i + vec2(0.0, 1.0)), f - vec2(0.0, 1.0));
    float d = dot(grad(i + vec2(1.0, 1.0)), f - vec2(1.0, 1.0));
    return mix(mix(a, b, u.x), mix(c, d, u.x), u.y);
}

void mainImage(out vec4 fragColor, in vec2 fragCoord) {
    vec2 p = fragCoord / iResolution.y * noise_scale + vec2(iTime * speed, iTime * speed * 0.6);
    float v = 0.0;
    float amp = 0.5;
    for (int i = 0; i < 8; i++) {
        if (i >= octaves) break;
        v += noise(p) * amp;
        p = p * 2.03 + vec2(1.7, 9.2);
        amp *= 0.5;
    }
    fragColor = vec4(mix(color_a.rgb, color_b.rgb, clamp(v + 0.5, 0.0, 1.0)), 1.0);
}
