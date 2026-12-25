// @kompy name="Glitch" category="Stylize" inputs=1
// @param float intensity = 0.5 [0, 1] "How often and how far blocks jump"
// @param float block = 24 [2, 200] "Block height in pixels"
// @param float rate = 12 [1, 60] "New glitches per second"

float hash(vec2 p) { return fract(sin(dot(p, vec2(127.1, 311.7))) * 43758.5453); }

void mainImage(out vec4 fragColor, in vec2 fragCoord) {
    vec2 uv = fragCoord / iResolution.xy;
    float t = floor(iTime * rate);
    float row = floor(fragCoord.y / block);
    float h = hash(vec2(row, t));
    float on = step(1.0 - intensity * 0.6, h);
    float shift = (hash(vec2(t, row * 7.0)) - 0.5) * 0.15 * intensity * on;
    vec2 p = uv + vec2(shift, 0.0);
    float split = 0.01 * intensity * on;
    vec4 c = texture(iChannel0, p);
    c.r = texture(iChannel0, p + vec2(split, 0.0)).r;
    c.b = texture(iChannel0, p - vec2(split, 0.0)).b;
    fragColor = c;
}
