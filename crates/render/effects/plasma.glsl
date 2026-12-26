// @kompy name="Plasma" category="Generate" inputs=0
// @param float speed = 1 [0, 10]
// @param float zoom = 1 [0.1, 10]
// @param bool grayscale = false

void mainImage(out vec4 fragColor, in vec2 fragCoord) {
    vec2 p = (fragCoord - 0.5 * iResolution.xy) / iResolution.y * 4.0 * zoom;
    float t = iTime * speed;
    float v = sin(p.x + t) + sin(p.y * 1.3 - t * 0.7) + sin((p.x + p.y) * 0.8 + t * 1.3)
            + sin(length(p + vec2(sin(t * 0.5), cos(t * 0.3)) * 2.0) * 2.0);
    vec3 col = 0.5 + 0.5 * cos(v * 1.5 + vec3(0.0, 2.1, 4.2));
    if (grayscale) col = vec3(dot(col, vec3(0.2126, 0.7152, 0.0722)));
    fragColor = vec4(col, 1.0);
}
