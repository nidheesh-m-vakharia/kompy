// @kompy name="Kaleidoscope" category="Distort" inputs=1
// @param int segments = 6 [2, 32] "Mirror segments"
// @param float spin = 0.2 [-5, 5] "Turns per second"
// @param point center = [0, 0]

void mainImage(out vec4 fragColor, in vec2 fragCoord) {
    vec2 p = fragCoord - center;
    float r = length(p);
    float a = atan(p.y, p.x) + iTime * spin * 6.2831853;
    float seg = 6.2831853 / float(segments);
    a = mod(a, seg);
    a = abs(a - seg * 0.5);
    vec2 q = center + r * vec2(cos(a), sin(a));
    fragColor = texture(iChannel0, q / iResolution.xy);
}
