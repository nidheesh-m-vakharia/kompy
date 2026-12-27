# Script-driven effects

An effect is one shader file. Kompy turns it into a node kind named
`fx.<file-stem>`: a filter when it has image inputs, a layer (generator)
when it has none. Its params get the inspector, keyframes, springs,
expressions, layouts and MCP like any other node, and every effect gets
the generic `mask` input and `mix` param.

The language is GLSL in the ShaderToy/WebGL style (paste most ShaderToy
single-pass shaders as they are) or WGSL.

## Where effect files live

| Source | Folder | Notes |
| --- | --- | --- |
| Built-in | embedded in Kompy (`crates/render/effects/`) | read-only examples |
| Library | `~/Library/Application Support/kompy/effects/` (or `$KOMPY_EFFECTS_LIBRARY`) | shared by every project |
| Project | `<project>/effects/` | travels with the project |

A file in a later row replaces one with the same stem in an earlier row.
File names are lowercase letters, digits and `_`, ending in `.glsl` (or
`.frag`) or `.wgsl`. Kompy watches the folders: saving a file re-renders
every node that uses it. If a file is removed, nodes using it show an error
instead of an image (nothing else breaks); restore the file or delete the
nodes.

## The header

The file starts with comment lines. Only the `@kompy` line is required.

```glsl
// @kompy name="Chromatic Wave" category="Stylize" inputs=1 color=display
// @param float amount = 0.02 [0, 0.1] "Strength of the split"
// @param color tint = [1, 0.8, 0.6, 1]
// @param point center = [0, 0]
// @param int steps = 8 [1, 64]
// @param bool invert = false
// @param enum mode = wave [wave, ripple, twist]
// @input source "Source"
// @doc One or more lines describing the effect.
```

`@kompy` keys:

| Key | Meaning |
| --- | --- |
| `name` | Label shown in the app (default: the file stem) |
| `category` | Library grouping (default `Effects`) |
| `inputs` | Image inputs, 0 to 4, bound to `iChannel0`... in order |
| `color` | `display` (default): straight-alpha sRGB in and out, like a web canvas; Kompy converts inputs, color params and the result between sRGB and its ACEScg working space. `linear`: Kompy's working space as is (linear ACEScg, premultiplied alpha) |

`@param <type> <name> = <default> [range or options] "doc"`:

| Type | Default | Range | In the shader |
| --- | --- | --- | --- |
| `float` | a number | `[min, max]`, optional | `float` |
| `int` | a whole number | `[min, max]`, optional | `int` |
| `bool` | `true` / `false` | | `bool` |
| `color` | `[r, g, b, a]` (linear ACEScg, as stored) | | `vec4`, converted to the shader's color space |
| `point` | `[x, y]` pixels from the frame centre, y down | | `vec2` in fragCoord pixels (origin bottom-left, y up) |
| `enum` | one of the options | `[a, b, c]`, required | `int`, plus constants `<name>_<option>` |

Param names are identifiers and must not shadow the built-in uniforms
below (or `size`, `scale`, `frame`, `mix`, `mask`).

`@input <name> "Label"` names inputs (default names: `source`, `input1`,
`input2`, `input3`).

## GLSL

Write `void mainImage(out vec4 fragColor, in vec2 fragCoord)`.

| Uniform | Type | Meaning |
| --- | --- | --- |
| `iResolution` | `vec3` | output size in pixels (z is 1) |
| `iTime` | `float` | seconds since the node's start (its time range start, else frame 0) |
| `iTimeDelta` | `float` | seconds per frame |
| `iFrame` | `int` | frames since the node's start |
| `iFrameRate`, `uFrameRate` | `float` | project frame rate |
| `iChannel0`..`iChannel3` | `sampler2D` | the inputs, linear filtering, clamped |
| `iChannelResolution[4]` | `vec3` | input sizes; zero when an input is not connected |
| `uProgress` | `float` | 0 to 1 across the node's time range (or the project) |
| `iMouse` | `vec4` | always zero (renders are deterministic) |
| `iDate` | `vec4` | fixed date, `w` = `iTime`, so renders never depend on the clock |

`fragCoord` has its origin at the bottom-left with y up, and
`texture(iChannel0, fragCoord / iResolution.xy)` reads the input the right
way up, exactly as on ShaderToy.

Any `#version` line is ignored. Multipass buffers, `iChannel` textures other
than the inputs, sound and keyboard inputs are not supported.

## WGSL

Write `fn main_image(frag_coord: vec2<f32>) -> vec4<f32>`. The same values
are module-scope variables (`iResolution`, `iTime`, `iFrame`, ...), params
are variables named after them, and the inputs are `iChannel0`..`iChannel3`
(`texture_2d<f32>`) with the sampler `iSampler`:

```wgsl
fn main_image(frag_coord: vec2<f32>) -> vec4<f32> {
    let uv = frag_coord / iResolution.xy;
    return textureSampleLevel(iChannel0, iSampler, uv, 0.0);
}
```

## Errors

Compile errors point at lines of your file. In the app they show under the
code editor and on the viewer; over MCP `create_effect` and
`update_effect` return them as `{line, message}`.

## Motion

Anything driven by `iTime`, `iFrame` or `uProgress` animates, and frames are
cached only when the shader does not use them. Params animate with
keyframes and easing like any other node. Motion blur samples between
frames, so `iTime` takes fractional values then.

## Agents

MCP tools: `list_effects`, `get_effect_source`, `create_effect` (name,
code, scope `project` or `library`), `update_effect` and `reload_effects`.
Agents can only write to the project's `effects/` folder and the user's
library.
