# Expressions

An expression is a short piece of JavaScript that computes a parameter's
value on every frame, like an After Effects expression. Any number, point or
color parameter can have one. The expression reads the parameter's own
static or keyframed value as `value`, so it can add motion on top of keys
instead of replacing them.

Expressions are deterministic: the same frame always gives the same result.
There is no `Math.random` and no `Date`; use `random(seed)` and
`noise(time)` instead.

## Where to write them

- In the app: click `=` next to a parameter in the inspector, type the
  expression, press Enter. Clear the field (or click `=` again) to remove it.
  Errors show under the field.
- Over MCP: `set_expression(node, param, expr)` and
  `clear_expression(node, param)`. `set_expression` checks the expression at
  the first, middle and last frame before applying it and explains what is
  wrong if it fails.
- In project.json: `{"expr": "wiggle(2, 20)", "base": [0, 0]}`, where
  `base` is the static value or `{"keys": [...]}`.

## What the result must be

| Parameter type | Return |
| --- | --- |
| number | a number |
| point | `[x, y]` (project pixels) |
| color | `[r, g, b, a]` in linear ACEScg (Kompy's working space, not sRGB); `[r, g, b]` keeps the current alpha |

A single expression is returned as is. Several statements are fine too; the
value of the last statement is the result:

```
let s = Math.sin(time * 4);
value * (1 + s * 0.1)
```

## Globals

| Name | Meaning |
| --- | --- |
| `time` | seconds from the start of the project |
| `frame` | frame number (fractional during motion blur) |
| `fps` | frames per second |
| `duration` | project length in seconds |
| `value` | the parameter's static or keyframed value at this time |
| `self` | `{ name, id, kind, inPoint, outPoint, progress }`: the layer's name, its time range in seconds, and how far through it we are (0 to 1) |
| `markers` | `{ name: { time, frame } }` for every marker |

## Helpers

| Helper | Does |
| --- | --- |
| `wiggle(freq, amp, octaves = 1, ampMult = 0.5, t = time, seed)` | `value` plus smooth random motion: `freq` wiggles per second, at most `amp` away (per component) |
| `noise(x, y = 0, seed = 0)` | smooth noise in -1 to 1 |
| `random(seed)`, `random(seed, max)`, `random(seed, min, max)` | the same pseudo-random number for the same seed |
| `clamp(x, lo, hi)` | limit a number or each component of an array |
| `mix(a, b, t)` or `lerp(a, b, t)` | blend numbers or arrays |
| `linear(t, tMin, tMax, a, b)` | map `t` from `tMin..tMax` to `a..b`, clamped; `linear(t, a, b)` takes `t` in 0 to 1 |
| `ease(...)`, `easeIn(...)`, `easeOut(...)` | the same, with smooth, accelerating or decelerating curves |
| `spring(t, freq = 2, decay = 5)` | 0 to 1 with overshoot, settling at 1; `t` in seconds |
| `pingpong(t, length)` | goes 0 up to `length` and back down |
| `valueAtTime(t)` | this parameter's static or keyframed value at another time (seconds) |
| `loopCycle()` | repeat the keyframes forever after the last one |
| `loopPingPong()` | play the keyframes forward, then backward, forever |
| `param(node, name, t = time)` | another layer's parameter (its expression runs too); `node` is a name or id |
| `fade(inDur = 0.3, outDur = inDur)` | `value` faded in at the layer's in point and out at its out point (seconds; 0 skips a ramp) |
| `fade(inStart, inDur, outEnd, outDur)` | the same with explicit times |
| `popIn(at = self.inPoint, freq = 2.4, decay = 6)` | `value` scaled by a spring from 0 (scale params) |
| `slideIn(from, at = self.inPoint, dur = 0.7)` | `value` plus an offset `from` that eases out to nothing |
| `bob(freq = 1, amp = 8)` | `value` bobbing on a sine (on y for a point) |

`param` lookups that come back to the same parameter are reported as a
cycle, for example `A.radius -> B.radius -> A.radius`. Each evaluation has a
time budget (100 ms by default), so an endless loop stops with an error
instead of freezing the app.

## Examples

Wiggle a position (2 wiggles per second, up to 30 px):

```
wiggle(2, 30)
```

Bounce a title's scale when the `doc_lands` marker hits:

```
const t = time - markers.doc_lands.time;
const s = t < 0 ? 0 : spring(t, 2.5, 6);
[s, s]
```

Follow another layer, 40 px to its right:

```
const p = param('Logo', 'position');
[p[0] + 40, p[1]]
```

Spin continuously, one turn every 4 seconds:

```
time * 90
```

Loop a rotation that is keyframed over the first two seconds:

```
loopCycle()
```

Fade a layer in and out over its own range (0.3 s each end):

```
fade()
```

Pop a title in on a spring when it starts, and slide it up 40 px:

```
popIn()          // on scale_xy
slideIn([0, 40]) // on translate
```

Fade in over a layer's first half second:

```
linear(time - self.inPoint, 0, 0.5, 0, 1)
```

## Errors

Errors name the node, the parameter, the line and column in the expression,
and the JavaScript message, for example:

```
expression on Title (n_k3v9q2xa).position (line 2, column 5): ReferenceError: offset is not defined
```

Results of the wrong type are reported the same way ("must return a point
[x, y], got a number").
