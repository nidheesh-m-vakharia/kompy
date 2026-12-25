// @kompy name="Wave Distort" category="Distort" inputs=1
// @param float amplitude = 12 [0, 200] "Displacement in pixels"
// @param float wavelength = 180 [4, 2000] "Distance between crests in pixels"
// @param float speed = 1.5 [-20, 20] "Crests per second"
// @param enum direction = horizontal [horizontal, vertical, both]

void mainImage(out vec4 fragColor, in vec2 fragCoord) {
    float t = iTime * speed * 6.2831853;
    vec2 p = fragCoord;
    vec2 off = vec2(0.0);
    if (direction != direction_vertical) off.x = sin(p.y / wavelength * 6.2831853 + t) * amplitude;
    if (direction != direction_horizontal) off.y = sin(p.x / wavelength * 6.2831853 + t) * amplitude;
    fragColor = texture(iChannel0, (p + off) / iResolution.xy);
}
