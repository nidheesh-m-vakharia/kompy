// @kompy name="Chromatic Aberration" category="Stylize" inputs=1
// @param float amount = 0.006 [0, 0.05] "How far red and blue split, as a fraction of the frame"
// @param point center = [0, 0] "Where the split is zero"
// @param bool animate = true "Breathe the split over time"
// @doc Splits red and blue away from a center, like a cheap lens.

void mainImage(out vec4 fragColor, in vec2 fragCoord) {
    vec2 uv = fragCoord / iResolution.xy;
    vec2 c = center / iResolution.xy;
    vec2 dir = uv - c;
    float k = amount * (animate ? 0.75 + 0.25 * sin(iTime * 2.0) : 1.0);
    vec4 g = texture(iChannel0, uv);
    float r = texture(iChannel0, uv + dir * k * 4.0).r;
    float b = texture(iChannel0, uv - dir * k * 4.0).b;
    fragColor = vec4(r, g.g, b, g.a);
}
