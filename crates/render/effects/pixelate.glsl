// @kompy name="Pixelate" category="Stylize" inputs=1
// @param float cell = 16 [1, 256] "Block size in pixels"
// @param bool round_dots = false "Draw each block as a dot"

void mainImage(out vec4 fragColor, in vec2 fragCoord) {
    vec2 c = floor(fragCoord / cell) * cell + cell * 0.5;
    vec4 col = texture(iChannel0, c / iResolution.xy);
    if (round_dots) {
        float d = length(fragCoord - c) / (cell * 0.5);
        col *= 1.0 - smoothstep(0.85, 1.0, d);
    }
    fragColor = col;
}
