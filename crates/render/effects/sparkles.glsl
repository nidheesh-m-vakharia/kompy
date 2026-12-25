// @kompy name="Sparkles" category="Generate" inputs=0
// @param float density = 60 [1, 400] "Sparkles across the width"
// @param float radius = 3 [0.5, 20] "Sparkle radius in pixels"
// @param float twinkle = 2 [0, 20] "Twinkles per second"
// @param color color = [1, 0.95, 0.8, 1]
// @doc Twinkling points on a transparent background; merge it over a shot.

float hash(vec2 p) { return fract(sin(dot(p, vec2(41.3, 289.1))) * 43758.5453); }

void mainImage(out vec4 fragColor, in vec2 fragCoord) {
    float cellSize = iResolution.x / density;
    vec2 cell = floor(fragCoord / cellSize);
    float a = 0.0;
    for (int y = -1; y <= 1; y++) {
        for (int x = -1; x <= 1; x++) {
            vec2 c = cell + vec2(float(x), float(y));
            vec2 pos = (c + vec2(hash(c), hash(c + 17.0))) * cellSize;
            float phase = hash(c + 3.0) * 6.2831853;
            float b = pow(0.5 + 0.5 * sin(iTime * twinkle * 6.2831853 * (0.5 + hash(c + 9.0)) + phase), 6.0);
            vec2 d = abs(fragCoord - pos);
            float core = exp(-dot(d, d) / (radius * radius));
            float star = exp(-d.x / (radius * 0.6)) * exp(-d.y / (radius * 6.0)) + exp(-d.y / (radius * 0.6)) * exp(-d.x / (radius * 6.0));
            a += (core + star * 0.35) * b;
        }
    }
    a = clamp(a, 0.0, 1.0);
    fragColor = vec4(color.rgb, a * color.a);
}
