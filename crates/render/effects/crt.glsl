// @kompy name="CRT" category="Stylize" inputs=1
// @param float curvature = 0.08 [0, 0.5] "Barrel bend of the glass"
// @param float scanlines = 0.35 [0, 1] "Scanline darkness"
// @param float line_count = 360 [60, 2000] "Scanlines across the height"
// @param float flicker = 0.03 [0, 0.3]

void mainImage(out vec4 fragColor, in vec2 fragCoord) {
    vec2 uv = fragCoord / iResolution.xy;
    vec2 q = uv * 2.0 - 1.0;
    q *= 1.0 + curvature * dot(q, q) * 0.5;
    vec2 p = q * 0.5 + 0.5;
    if (p.x < 0.0 || p.x > 1.0 || p.y < 0.0 || p.y > 1.0) {
        fragColor = vec4(0.0, 0.0, 0.0, 1.0);
        return;
    }
    vec4 c = texture(iChannel0, p);
    float line = 0.5 + 0.5 * sin(p.y * line_count * 3.14159265);
    c.rgb *= 1.0 - scanlines * (1.0 - line);
    float m = mod(fragCoord.x, 3.0);
    vec3 phosphor = vec3(m < 1.0 ? 1.0 : 0.8, (m >= 1.0 && m < 2.0) ? 1.0 : 0.8, m >= 2.0 ? 1.0 : 0.8);
    c.rgb *= phosphor * (1.0 - flicker * (0.5 + 0.5 * sin(iTime * 60.0)));
    fragColor = vec4(c.rgb, 1.0);
}
