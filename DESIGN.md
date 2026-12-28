# Kompy design

Kompy is a local, node-based compositor. A person (through a GPUI desktop app)
and an AI agent (through MCP) edit the same live project. Nothing leaves the
machine: no accounts, telemetry, cloud services or network listeners.

This document is the plan. Where the implementation differs or is incomplete,
the "Status" section at the end says so.

## 1. Prior art (brief)

**ComfyUI.** Two JSON formats: the UI workflow (nodes with numeric ids, a
`links` array, positional `widgets_values`) and the API prompt (map of node id
to `{class_type, inputs}` with links as `[node_id, output_index]`). Positional
widget values break when a node gains a parameter, and output indexes break when
outputs are reordered. Execution is pull-based from output nodes; each node's
result is cached under a signature of its class, inputs and upstream
signatures, so after an edit only the changed node and its downstream rerun.
Kompy keeps that signature-cache idea, and fixes the format problem: parameters
and ports are referenced by stable names, never by position.

**Nuke.** A DAG flowing top to bottom. Nodes have named inputs (Merge: `B`
background, `A` foreground, `mask`). The working space is linear and
premultiplied; Merge `over` is `A + B*(1-a)`. Almost every node has a `mask`
input and a `mix` slider. Each image carries a bounding box (data window)
separate from the format, so blur expands the box and a small text element
costs only its box. Evaluation is per-request region (ROI) pulled upstream.

**Fusion.** Same DAG, colored inputs (background, foreground, effect mask).
Masks are their own tools (rectangle, ellipse, polygon, bspline) that chain,
each with a combine mode (add, subtract, intersect...), soft edge (feather),
border width (expand/contract), invert. Every tool accepts an effect mask.
Domain of definition (DoD) and region of interest (RoI) like Nuke.

Kompy takes: named ports, a `mask` port plus `mix` on every effect, mask nodes
chaining with combine modes, premultiplied linear working space, DoD/RoI-based
evaluation, signature caching.

## 2. Architecture

```
            +---------------- app (GPUI) ----------------+
            |  canvas | viewer | inspector | timeline     |
            +----+--------------------------+------------+
                 | Command                  | RenderRequest
                 v                          v
  agent (MCP) -> core::Session ------> render::Renderer (own thread)
  over socket    (command bus,           |  graph eval, WGSL, cache
  or stdio        undo, events)          v
                                      media (decode / encode via ffmpeg)
  cli: headless render, headless MCP (same Session + Renderer, no GPUI)
```

### Crates

| crate | depends on | contents |
| --- | --- | --- |
| `kompy-core` | serde | ids, project model, params, keyframes, masks, shapes, commands, undo, session, events, file format, migrations, path policy. No GPU, no UI. |
| `kompy-render` | core, media, wgpu | node catalog (manifests + WGSL), evaluation, texture pool, cache, CPU rasterizers (text, SVG, shapes, masks), readback |
| `kompy-media` | core | ffmpeg probe/decode/encode processes, image and EXR IO, encoder detection, export validation |
| `kompy-agent` | core, render, media, rmcp | MCP tool server, socket listener, stdio bridge |
| `kompy-app` | all, gpui-ce | desktop UI |
| `kompy` (cli) | core, render, media, agent | `kompy render`, `kompy mcp`, `kompy export` |

## 3. GPUI choice and the zero-copy viewer

Options checked (December 2026):

* **`gpui` 0.3.0 (Zed upstream, crates.io).** On macOS it renders with Metal.
  Its `surface()` element only accepts `CVPixelBuffer`s in
  `420YpCbCr8BiPlanarFullRange` (it asserts on anything else). That is 8-bit
  with 4:2:0 chroma: fine for screen share, wrong for a compositor viewer. A
  wgpu texture cannot be shown without converting to YUV.
* **`gpui-fast`, `gpui-pre`.** Snapshots/optimization forks of upstream, same
  surface limitation.
* **`gpui-ce` 0.3.0 (community edition, ~1.8k stars, active).** Has a wgpu
  renderer for macOS (`gpui_ce_platform/macos-wgpu`) and a `custom-gpu`
  feature: `Window::gpu_context()` returns GPUI's own
  `(Arc<wgpu::Device>, Arc<wgpu::Queue>)`, and
  `surface(SurfaceSource::Texture { texture: Arc<wgpu::Texture>, size })`
  samples that texture directly in GPUI's render pass.

**Decision: `gpui-ce =0.3.0`, `gpui_ce_platform =0.3.0` (feature
`macos-wgpu`), `gpui_ce_wgpu =0.3.0` (feature `custom-gpu`), plus
`gpui_ce_components =0.3.0` (shadcn-style component library) for UI
controls.** The 0.3.0 release of `gpui_ce_macos` deadlocks when the first
window opens (an `if let` holds the platform lock while the launch callback
re-locks it); it is vendored in `third_party/gpui_ce_macos` with that fix
and applied through `[patch.crates-io]`. Drop the patch when 0.3.1+ ships
the upstream fix. The renderer
uses the exact `wgpu` version gpui-ce links (29.x) so the device is shared.
The viewer image never leaves the GPU: render graph -> linear Rgba16Float
texture -> display-transform pass -> Rgba8Unorm (sRGB-encoded) texture ->
GPUI samples it. GPUI's swapchain is non-sRGB `Bgra8Unorm`, so the encoded
values pass through unchanged.

Headless (CLI, headless MCP) creates its own wgpu device; render code takes a
`(Device, Queue)` and does not care where it came from.

Risk: the UI and renders share one GPU queue. Long renders are split into
per-node submissions so GPUI frames interleave, and preview resolution drops
during interaction.

## 4. Data model (`kompy-core`)

* `Rational { num: i64, den: i64 }` for frame rates and time. Frames are
  integers; seconds are derived.
* IDs are short random strings with a type prefix (`n_` node, `k_` keyframe,
  `p_` path point), generated once and never reused. Random (not counters) so
  two git branches can add nodes without colliding.
* `Project { schema, settings, nodes: BTreeMap<NodeId, Node>, approved_paths? }`
  (`approved_paths` is NOT stored in the project; see section 8).
* `Settings { width, height, frame_rate: Rational, duration: u32 frames,
  background, working_precision: F16|F32 }`.
* `Node { id, kind, name, position, params: BTreeMap<String, Param>,
  inputs: BTreeMap<String, Option<Link>>, time: Option<TimeRange>, bypass }`.
  A `Link { node, port }` points at an upstream node's output port (all
  nodes have one output, `out`, today; the field exists so the format does
  not change if multi-output nodes appear).
* Port id = `(node id, port name)`. Port names come from the node kind's
  manifest and are stable.
* `Param` = `Static(Value)` or `Animated { keys: Vec<Keyframe> }`.
  `Value` = `Float | Int | Bool | Color([f32;4] linear) | Point([f32;2]) |
  String | Enum | Path(BezierPath) | ...`. Numeric, color and point values are
  animatable; `Path` is animatable point-wise (same point count).
* `Keyframe { id, frame, value, interp: Hold|Linear|Bezier, in/out tangents }`.
* `TimeRange { start, end, offset }` gives After-Effects-style layer timing:
  the node is transparent outside `[start, end)`, and media nodes read source
  frame `t - offset`.

The node kind's manifest (in `kompy-render`'s catalog, exposed to core as data)
defines params, types, ranges, defaults and ports. Core validates commands
against it.

## 5. Commands, undo, live updates

Every edit is a `Command` applied through `Session::apply(cmd, actor)`:

```
AddNode, DeleteNode, Connect, Disconnect, SetParam, SetKeyframe,
DeleteKeyframe, MoveNodes, RenameNode, SetTimeRange, SetBypass,
SetSettings, Batch(Vec<Command>)
```

* `apply` validates (kind exists, param exists, type and range, no cycles,
  ports exist), mutates, and returns the inverse command. Batches apply all or
  nothing (validate-then-apply on a clone, swap on success).
* The history stack stores `{ actor: User|Agent(name), label, forward,
  inverse }`. Undo/redo apply inverses through the same path. The person can
  undo agent entries; the UI marks them.
* Every applied entry bumps a revision and broadcasts `Event { revision,
  actor, touched nodes }` to subscribers (UI, agent, renderer).
* UI drags coalesce: continuous edits to the same param within one gesture
  merge into one history entry.
* There is no other mutation path. The agent crate only sees `Session`.

## 6. Render pipeline (`kompy-render`)

* **Catalog.** Each node kind is a manifest (`effects/<name>/manifest.json`)
  plus WGSL. A manifest lists ports, params (name, type, default, range,
  animatable), passes (for multi-pass effects such as separable blur) and how
  params map into the uniform block. The catalog loads them at startup from
  embedded files; adding an effect means adding a folder, no core changes.
  Built-in generators that need CPU rasterization (text, SVG, shape, bezier
  mask) are Rust-implemented kinds with the same manifest format.
* **Conventions.** Working textures are `Rgba16Float` (or `Rgba32Float`),
  linear light, premultiplied alpha. Effects are compute shaders with
  `@group(0)`: inputs as `texture_2d<f32>`, a sampler, output
  `texture_storage_2d`, params uniform. Every effect gets `mask` and `mix`
  handled by one shared final pass so each shader stays simple.
* **Evaluation.** Pull-based from the requested node at frame `t`, at a
  resolution scale. Each node computes a signature = hash(kind, resolved
  param values at `t`, input signatures, scale, region). Unchanged signatures
  hit the cache, so after a param change only that node and its downstream
  rerun. Static params resolve to the same value at every frame, so
  scrubbing a graph with one animated node only reruns that branch.
* **Regions.** Each image has a data window (DoD). Generators produce only
  their bounds (text box, shape bounds). Blur and glow grow the window.
  The requested region is the viewer's visible area at the current zoom.
* **Cache.** GPU textures keyed by signature, LRU under a byte budget
  (default 1 GiB, configurable). A texture pool reuses freed allocations by
  size/format.
* **Threads.** The renderer runs on its own thread with a request channel.
  Requests coalesce (latest wins for the viewer). The UI thread never waits
  on the GPU.
* **Interaction.** While a slider/handle is dragged the viewer renders at
  1/2 or 1/4 scale, then refines.
* **Color.** One fixed working space: scene-linear ACEScg (AP1, ACES
  white), with no project color settings. Input -> working -> output is
  decided only by formats. Media nodes resolve their input space from the
  file (video color tags and camera log names in metadata, ICC profile
  descriptions, EXR chromaticities; untagged video is assumed Rec.709 and
  `check` says so); their `input_transfer` and `input_gamut` params
  override either half on its own. They decode with
  `to_work(code, transfer, gamut)`. Outputs convert by format: sRGB
  for stills and the viewer, Rec.709 primaries with the BT.1886 gamma 2.4
  for video (tagged bt709, so a reference display matches the viewer;
  QuickTime's own gamma makes it look slightly lighter), ACEScg for EXR
  (tagged with AP1 chromaticities). `kompy_core::color` is the single
  source of the primaries, Bradford-adapted matrices and transfer curves;
  `kompy_render::color` generates the WGSL helpers (`to_work`,
  `srgb_to_work`, `work_to_rec709`, `luma`) prepended to every shader.
  Colors are stored in ACEScg (schema 2 migrated linear Rec.709 colors);
  commands also take sRGB hex. Display-mode effect files are converted to
  and from sRGB around the shader.

## 7. Project format

```
my-title.kompy/
  project.json          versioned, pretty-printed, sorted keys, diffable
  media/                optional copied assets
  .cache/               disposable (thumbnails, proxies); gitignored
  project.autosave.json written atomically while dirty
```

* `{"schema": N, ...}` top-level. Loading runs `migrate_vN_to_vN+1` steps on
  the raw JSON before deserializing. Unknown future schemas are refused with a
  clear error.
* Maps are `BTreeMap`s so output order is stable; floats are written with
  shortest round-trip formatting.
* Frame rates are rationals: `{"num": 24000, "den": 1001}`.
* Media paths are stored relative to the project folder.
* Save = write `project.json.tmp`, fsync, rename over `project.json`, fsync
  dir. Autosave does the same to `project.autosave.json` every 30 s while
  dirty; on open, a newer autosave is offered for recovery.

## 8. Agent protocol (`kompy-agent`)

* MCP via `rmcp`. Tools (names are the API):
  `get_project`, `get_node`, `get_timeline`, `list_node_kinds` (catalog with
  JSON schemas), `add_node`, `delete_node`, `connect`, `disconnect`,
  `set_params`, `set_keyframes`, `delete_keyframes`, `set_mask_path`,
  `set_time_range`, `apply_batch`, `undo`, `redo`, `render_frame` (returns an
  MCP image), `export_start`, `export_status`, `export_cancel`,
  `list_encoders`.
* **Transport.** The running app listens on a Unix domain socket in a
  per-user `0700` directory (`$TMPDIR/kompy-$UID/<project-id>.sock`); no TCP.
  `kompy mcp` (the stdio bridge the agent launches) connects to that socket
  and pipes bytes both ways; the MCP server itself runs inside the app.
  `kompy mcp --headless <project>` runs the same server over stdio with its
  own Session and Renderer. Windows would use a named pipe (not built yet).
* **Errors** state what was wrong and what is valid, e.g.
  `param "radius" on node n_x (blur) expects float in [0, 500], got "big"`,
  or `unknown port "src"; blur has inputs: source, mask`.
* **Attribution.** Agent commands carry `Actor::Agent(client name)`; the
  history panel and node badges show them; the person can undo them.
* **File access.** Paths given by the agent are resolved, canonicalized and
  must sit inside the project folder or a path the person approved. Approvals
  live in the user's config (`~/Library/Application Support/kompy/
  approved_paths.json`), never in the project, so a project file cannot grant
  itself access.

## 9. Export (`kompy-media`)

* Frames render on the render thread, read back to CPU (unavoidable for an
  external encoder), and stream as raw `rgba64le` or `gbrapf32le` to an
  `ffmpeg` child process over stdin. No temp files.
* Encoder detection parses `ffmpeg -hide_banner -encoders` and prefers
  hardware encoders (`h264_videotoolbox`, `hevc_videotoolbox`,
  `prores_videotoolbox`) when present, falling back to `libx264`, `libx265`,
  `libsvtav1`/`libaom-av1`, `libvpx-vp9`, `prores_ks`, `dnxhd`.
* A validation table (codec x container x pixel format x alpha x bit depth)
  runs before export and explains invalid combinations: e.g. "H.264 does not
  carry alpha; use ProRes 4444 in MOV or VP9 in WebM". DNxHR needs fixed
  profiles; odd dimensions are rejected for 4:2:0.
* Stills/sequences: PNG, JPEG, TIFF, WebP and GIF via `ffmpeg` image muxers
  or the `image` crate, OpenEXR via `exr` (half or float, linear).
* **Licensing.** Kompy does not bundle FFmpeg; it runs the `ffmpeg` found on
  `PATH` (or `KOMPY_FFMPEG`). Homebrew's build is GPL (it links x264/x265).
  Anyone redistributing Kompy with an FFmpeg build must follow that build's
  license; an LGPL build without x264/x265 still has VideoToolbox, ProRes,
  DNxHD, VP9 (libvpx, BSD) and AV1 (SVT-AV1, BSD).

## 10. UI (`kompy-app`)

Figma's interaction model: left panel (nodes, assets), center infinite canvas
(graph, viewer, or split), right inspector, floating toolbar, timeline docked
below with layer bars, dope sheet and curve editor. Space-drag / trackpad pan,
pinch / ctrl-scroll zoom around the cursor, marquee multi-select, snapping,
on-canvas transform handles in the viewer, Cmd-K command palette, Cmd-Z /
Shift-Cmd-Z, Delete, Cmd-D duplicate.

The canvas draws nodes as plain GPUI quads/text; the edges are one path per
edge; offscreen nodes are culled so 500 nodes stay cheap.

## 10b. Expressions (script-driven motion)

Any number, point or color param can carry a JavaScript expression, like an
After Effects expression: `Param::Expression { expr, base }` in core, stored
in project.json as `{"expr": "...", "base": ...}`. Core only stores and
validates it; the `kompy-script` crate runs it. The renderer, the inspector,
the curve editor and the agent tools all resolve params through it, so cache
signatures are built from resolved values and re-render exactly when an
expression's output changes. Globals and helpers are listed in
docs/expressions.md.

**Engine: QuickJS through `rquickjs` (MIT).** Chosen over Boa (pure Rust):

- **Speed:** expressions run per param per frame (and per motion-blur
  sample), so per-call overhead matters. QuickJS compiles each expression
  once to bytecode and calls it cheaply. Boa's interpreter is slower and much
  heavier to compile.
- **Determinism:** `Math.random` and `Date` are replaced with functions that
  explain the alternative. `noise`, `random` and `wiggle` are pure functions
  of their inputs (integer hashing), so a frame renders the same everywhere.
- **Safety:** QuickJS's interrupt handler enforces a per-evaluation time
  budget, and the runtime has memory and stack limits.
- **Build:** a small vendored C library (the `cc` crate builds it), with no
  system dependency.

Context (`time`, `value`, `self`, `markers`) is passed to each compiled
expression as arguments rather than set as globals. That makes `param()`
re-entrant: one expression can read another layer's expression mid-run, and a
resolution stack reports cycles.

## 10c. Shader effects (effect files)

A GLSL or WGSL file whose first line is a `// @kompy` header becomes a node
kind `fx.<name>`; `// @param` lines become typed, animatable params. Effects
with inputs are filters (they get `mask` and `mix` like other effects);
effects without inputs are generators. Files come from three places, later
ones shadowing earlier: built-in examples, the user library and the
project's `effects/` folder. The app polls them once a second; a change
reloads the registry and refreshes the catalog, so an edit re-renders the
nodes using it. Compile
errors are reported with the file's own line numbers. Params reach the
shader through the same resolved values as every other node, so keyframes
and expressions drive effect params with no extra code. Format and uniforms
are in docs/effects.md.

## 10d. Strips and stacks (timeline on the graph)

Timing lives on the graph in two kinds. A **strip** puts one input on the
clock of the stack it feeds: its time range is the window it shows in
(transparent outside), the range's offset is where its source's frame 0
lands, and `opacity`, `fade_in` and `fade_out` scale it. A **stack** layers
any number of inputs (`layers.0` in front) on a clock of its own that starts
at 0; `length` ends it (0: the project's duration).

Time is remapped only at strips: the renderer evaluates a strip's source at
`frame - offset`. Video and image sequences show nothing outside their
frames (before frame 0, after the last), so a window longer than its media
goes empty rather than freezing; `check` reports it as `source_ended` or
`source_not_started`. `add_layer` and `set_time_range` start a new window's
media at its start (offset = start, minus `source_in`); changing an existing
range keeps its offset, so moving an edge trims.

A strip's `speed` param retimes its source (`Node::strip_source_frame`, the
one mapping the renderer, nested stack clocks and `check` share): the
window start shows source frame `start - offset`, and the source advances
by `speed` per frame (0.5 slow, -1 reverse, 0 freeze; keyframed speed is
summed frame by frame, so ramps hold their place; nearest frame, no
blending). Editorial operations live in `kompy_core::edit` (split, ripple
delete and trim, slip, roll, set speed, reverse, freeze). Each reads the
project and returns a batch of ordinary commands, so it is one undo step
from the app (S, Shift-Delete, palette; Alt-drag a bar to slip or an edge
to roll, Shift-drag an edge to ripple-trim) or MCP. Ripples move later
strips on the same stack and, on a top-level stack, markers and free
audio clips; keyframes are not moved.

OpenTimelineIO (`kompy_core::otio`) maps onto the same model. Import makes
one stack: each clip a strip of a media node (one node per file), video
tracks front to back from the top, a dissolve as a fade-in on the incoming
strip over the outgoing one, `LinearTimeWarp` as speed, clip, track and
timeline markers as project markers (clip times converted to timeline
time; media timecode starts are subtracted), audio tracks as audio clips;
an empty project takes the timeline's frame rate. Export groups a stack's
strips into non-overlapping tracks (a strip fading in over a track's last
clip becomes a dissolve, cut at the middle of the overlap) and adds the
project's audio clips and markers for a top-level stack. Both return a
report of what could not be carried (other effects and transitions,
nested stacks, Kompy-only sources), and import is one undo step. So a stack fed into another stack through a strip is
footage there. Moving that strip (start, end and offset together) or trimming
it (start or end alone) never changes the inner stack's strips. Grouping is
a stack inside a stack.

`layers` is a variadic port (`PortSpec::variadic`): connecting to the bare
name appends the next index, and `NodeKindSpec::ports` lists connected
indices in numeric order. `Project::stack_frame` gives where a stack's clock
stands at a project frame, following the strips that hold it. The canvas
uses it to draw each layer's window and playhead in stack and strip rows.

## 10e. Tracking

A `tracker` node passes its source through and holds up to four points as
ordinary keyframed point params (`track_1` .. `track_4`), each with a
`confidence_N` param (0-1, keyed per frame). Keyframe editing, undo,
expressions (`param('Tracker', 'track_1')`) and `follow` ("Tracker:track_1")
work on tracks unchanged.

Tracking runs as a job (`kompy_agent::TrackManager`, shared by the app and
agents through `Jobs`, like exports): it renders the tracker's source
through the host's `RenderFn` at full size, and `kompy_media::track`
matches each point. That is the classic compositor tracker: a pattern cut
around the point on the start frame, searched in each frame by normalized
cross-correlation around a constant-velocity prediction, refined to
sub-pixel with a parabola fit; the peak score is the confidence. A point
stops at the first frame below `min_confidence`. When the job ends (done or
cancelled) one batch writes a key per tracked frame, keeping keys outside
those frames, so forward and backward runs from one frame build one track.
Learned trackers (#19) and planar and camera solves (#20, #21) build on
this.

## 11. Risks

1. **GPUI fork churn.** gpui-ce is pinned exactly. If it stalls, the viewer
   path falls back to upstream gpui with an IOSurface + YUV conversion (lossy)
   or a CPU upload.
2. **Shared queue contention** between UI and renders (section 3).
3. **FFmpeg availability and license** (section 9). Decoding also depends on
   it; without ffmpeg, video nodes report a clear error and image nodes still
   work.
4. **Text shaping quality.** cosmic-text covers shaping and fallback; complex
   typography is out of scope.
5. **Real-time video decode.** One ffmpeg process per video node with
   VideoToolbox; seeking restarts the process. Mitigated two ways. Footage
   larger than 1080p gets a viewer proxy (`kompy_media::proxy`): a JPEG
   sequence at most 1280 px on its long edge, built in the background into
   `.cache/proxies/`, keyed by the source's path, size and mtime, so any
   frame decodes without ffmpeg. Only the viewer's renderer reads proxies
   (`Renderer::set_use_proxies`), and only when they have the pixels the
   view needs; exports, agent frames and checks always read the original.
   4K long-GOP H.264 scrubs backward at over 200 fps. Without a proxy,
   stepping backward decodes a run of frames before the target into the
   cache, so a step back costs a cache hit, not an ffmpeg restart.
6. **Single platform first.** macOS on Apple Silicon is the target; code
   avoids macOS-only APIs outside the GPUI platform crate and the socket path.

## 12. Status

As of December 2026, on macOS 26 / Apple M4 Pro.

**M1, GPU frame in GPUI without a CPU copy: works.** gpui-ce `custom-gpu`
shares GPUI's wgpu device; the viewer samples the render texture directly.
Requires the vendored `gpui_ce_macos` deadlock patch (section 3).

**M2, core, commands, undo, save/load, headless render: works.** Typed
commands validated against node specs, snapshot undo/redo with actor
attribution, drag coalescing, atomic batches, versioned project.json with
migrations, atomic save and autosave. Headless image, blur, merge to PNG.

**M3, graph canvas, inspector, viewer: works, with gaps.** Infinite canvas
(pan, zoom, snapping to a grid, marquee, wire dragging, context menus),
component-based inspector, viewer with zoom and pan, resizable panels,
command palette, and Figma-style viewer tools: Move (point handles, a
transform gizmo for translate/scale/rotate), Hand, Pen (bezier masks),
Rectangle/Ellipse (shapes, or masks with Alt) and Text, with path point
editing and snapping to the frame. Gaps: graph snapping is grid-only (no
alignment guides); clicking the viewer does not pick the layer under the
cursor; the pen makes closed masks only. The viewer tools and keyframe
gestures compile, launch and are unit-tested, but have not been exercised by
hand.

**M4, MCP server with frame rendering: works.** 22 tools over rmcp; the app
listens on a per-user Unix socket, `kompy mcp` bridges stdio to it, and
`kompy mcp --headless` runs without the app. Agent edits are attributed and
undoable. Gap: no in-app prompt to approve a path outside the project (the
approvals file and API exist).

**M5, video input, timeline, keyframes: works, with gaps.** Video and
image-sequence input through ffmpeg (seek, rational frame rates, time
offsets, decode-ahead), layer bars with trim and slide, keyframes with
hold/linear/bezier interpolation, dope-sheet rows with selectable,
draggable keys and interpolation/ease menus, and a Curves view with
draggable keys and bezier ease handles. Gaps: the shared ruler does not
follow the curve editor's zoom; no box selection of keys; one ease per key
applies to all components of a point or color. Audio is only passed through
on export (re-encoded), not played.

**M6, masks, shapes, SVG, effects library: works, with gaps.** Rectangle,
ellipse and bezier masks (SDF feather and expansion, invert, combine modes,
animated points), vector shapes with fill and stroke, SVG import, text, and
the effects listed in the README, each a manifest plus WGSL with a generic
mask/mix pass. Gaps: SVG `<text>` is not drawn; an open path's stroke also
strokes its closing edge; effects process the full frame (no region of
interest); very large blur radii sample sparsely rather than downsampling.

**M7, full export: works, with gaps.** Codecs, containers, stills and
sequences as listed in the README, validated before starting, VideoToolbox
when present, progress and cancel, audio passthrough. Video encodes Rec.709
with the BT.1886 gamma 2.4 (see Color in section 6). Gaps: WebP is lossless
only; GIF alpha is 1-bit. In a debug build a
30-frame 1080p render (text, matte, glow over video) downscaled to 640x360
H.265 took 9.4 s; release-build export speed is not yet measured.

**M8, performance pass: done; all targets met.** Release build, Apple M4 Pro
(12-core CPU: 8 performance + 4 efficiency; 16-core GPU), 24 GB, macOS 26.6. Reproduce with
`kompy bench` and `KOMPY_PERF=1 kompy-app <project>` (or `KOMPY_PERF=play`).

| Target | Measured |
| --- | --- |
| 60 fps UI, 500 nodes on the canvas | 60.0 fps (vsync-locked), interval p95 17.0 ms, while panning continuously with all 500 nodes in view |
| 60 fps UI during render | 60.0 fps while the viewer re-renders 1080p H.264 video through a 10-node graph every frame |
| Param change to 1080p preview < 33 ms (10 nodes) | median 2.8-4.2 ms, p90 under 11 ms, max 13 ms (GPU work complete); half-res preview median 1.3 ms |
| Real-time 1080p30 playback of that graph | 175 fps with mid-graph animation (4 of 10 nodes per frame); 56-58 fps with 1080p H.264 video decoded through all 10 nodes |
| Cold start < 1 s | 0.35-0.50 s from launch to first viewer frame (500-node project and the video project), with a warm shader cache; the first launch after a fresh build spends about 1.5 s compiling Metal shaders |

What made the difference: mid-render cache eviction (a 500-node render no
longer holds every intermediate texture; first frame 3.3 s to 0.35 s);
windowed layer and timeline lists, two batched wire paths, and
level-of-detail node cards when zoomed out (UI 1.7 fps to 60 fps on the
500-node project); video frames uploaded as raw 16-bit bytes to
Rgba16Unorm with a decode-ahead thread (video playback 34 to 56 fps).

**Acceptance ("done when").** `crates/agent/tests/acceptance.rs` drives the
whole scenario over MCP from an empty project: video plate, text, an
ellipse mask through a matte, and a glow, added in one atomic batch, then
the mask keyframed to open over the first second.
Rendered frames are checked: 0% bright text pixels at frame 0 (mask closed),
3.7% at frame 29 (open). A deliberate mistake (glow intensity 20) is caught
from the frame because the lit area is 3.1x the bare text's, then undone
(2.16x afterwards, so the glow is still present). The export is H.265,
verified with ffprobe as hevc, 30 frames, 640x360. In the same live session
the person undoes the agent's last edit, and the saved project reopens with
the animation intact. `crates/cli/tests/mcp_stdio.rs` exercises the real
`kompy mcp --headless` binary over stdio. The person-side check uses the
session API rather than clicking through the GUI.

**Tests:** core (commands, undo, keyframes, round trips, paths), render
(alpha and blend math, incremental evaluation, 32 golden images for effects,
masks, shapes, text, SVG, video time mapping), media (video decode against
ffmpeg, real H.264/H.265/ProRes exports, export validation), agent (tools,
batch atomicity, error text, path policy, socket transport, acceptance).
