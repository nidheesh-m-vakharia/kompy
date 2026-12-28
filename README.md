<p align="center"><img src="assets/banner.png" alt="Kompy: a fast node compositor you and your agent edit together"></p>

# Kompy

Kompy is a local, node-based compositor written in Rust: a node graph like
Nuke or Fusion, layers and keyframes like After Effects, and a Figma-style
editor. A person and an AI agent edit the same live project; the agent
connects over MCP. Everything runs on your machine: no accounts, telemetry,
cloud services or network listeners (the agent socket is a Unix socket).

Status: working, early. macOS on Apple Silicon is the developed platform.
See [DESIGN.md](DESIGN.md) for the architecture and a per-milestone status.

## Features

**Nodes** (each is a manifest plus a WGSL shader in `crates/render/nodes`):

| Category | Nodes |
| --- | --- |
| Inputs | image, image sequence, video, SVG, solid, gradient, text, shape (rectangle, ellipse, polygon, star, bezier path; fill and stroke) |
| Compositing | merge (18 blend modes, premultiplied), transform, crop, premultiply, unpremultiply, shuffle, matte (alpha and luma, normal and inverted) |
| Effects | blur, sharpen, glow, drop shadow, levels, curves, hue/saturation, exposure, invert, chroma key, noise, distort (wave, twirl, bulge, ripple) |
| Masks | rectangle, ellipse, bezier; feather, expansion, invert, opacity, add/subtract/intersect/difference chaining, animated points |
| Tracking | tracker (up to four points, sub-pixel pattern matching, forward and backward, per-frame confidence; layers follow a track) |
| Outputs | viewer, export |

Every effect marked maskable gets a `mask` input and a `mix` param. Any
number, color, point or path parameter can be keyframed (hold, linear, bezier
easing). Nodes have After Effects style time ranges (trim and slide).

**Editing:** split (S), ripple delete (Shift-Delete) and ripple trim
(Shift-drag an edge), slip (Alt-drag a bar), roll (Alt-drag an edge),
speed with reverse, freeze frames and keyframed speed ramps, each one undo
step, from the app or MCP (`split_strip`, `ripple_delete`, `ripple_trim`,
`slip_strip`, `roll_cut`, `set_speed`, `reverse_strip`, `freeze_frame`).

**Exchange with editing apps:** OpenTimelineIO (`.otio`) import and
export. Import (Cmd-I, drag-and-drop, or `import_timeline`) turns a cut
from Resolve, Premiere or Final Cut into a stack: clips as strips (higher
tracks in front), dissolves as fades, speed changes, markers and audio
tracks. Export (palette, or `export_timeline`) writes a stack back out.
Anything that cannot be carried over is listed, not dropped.

**Timeline on the graph:** a strip puts a source on its stack's clock (time
window, fades); a stack layers strips, `layers.0` in front, on a clock of its
own. Feed a stack into another stack through a strip and it plays as footage:
moving or trimming it never changes its inside timing. Stack and strip nodes
show each layer's window and the playhead in the canvas.

**Scripting:**

- **Shader effects:** a GLSL (ShaderToy style) or WGSL file with a
  `// @kompy` header becomes an `fx.<name>` node, with `// @param` lines as
  inspector params. Built-in examples, a user library and a project
  `effects/` folder, hot reload, and an in-app code editor with inline
  compile errors. See docs/effects.md.
- **Expressions:** any number, point or color param (effect params included)
  can carry a JavaScript expression, After Effects style, with deterministic
  `wiggle`, `noise` and `random`. See docs/expressions.md.

**Proxies:** footage larger than 1080p gets a small JPEG proxy, built in
the background into the project's `.cache/`, so the viewer scrubs 4K
smoothly in either direction. The viewer shows "proxy" while it uses one;
exports and agent frames always read the original.

**Rendering:** wgpu compute shaders, premultiplied alpha, 16-bit float by
default (32-bit optional).

**Color:** one fixed working space, scene-linear ACEScg. Nothing to set up:
each input is converted from the color space its file declares (video tags
and camera log metadata such as S-Log3, LogC3/4, V-Log, Canon Log 3,
Log3G10, Apple Log and DaVinci Intermediate; ICC profiles; EXR
chromaticities), and each output by its format (video Rec.709 gamma 2.4,
stills and the viewer sRGB, EXR ACEScg). A media node's Input transfer (gamma or
log curve) and Input gamut (primaries) params set either half explicitly for
mis-tagged files, and `check` flags inputs whose space had to be assumed. Color params are linear ACEScg; agents can
pass sRGB hex (`"#ff6600"`). Only nodes downstream of a change
re-render (content-hash cache, GPU texture pool with a memory budget).

**Editor:** grayscale UI (Radix gray scale, Raycast icons, gpui-ce components):
infinite graph canvas, viewer showing the GPU texture directly, inspector,
timeline with layer bars and keyframes, floating toolbar, command palette,
export dialog, drag-and-drop import, undo for everything including the
agent's edits.

**Agent tools (MCP):** get_project, get_node, get_timeline, list_node_kinds
(with JSON schemas), add_node, delete_node, connect, disconnect, set_params,
set_keyframes, delete_keyframes, set_time_range, set_mask_path, apply_batch
(atomic, one undo step), undo, redo, save_project, render_frame (returns a
PNG), export_start, export_status, export_cancel, list_encoders, add_layer
(one animated element on a stack in one call), list_fonts, measure_text,
import_file (copy or write an asset into the project), track_points,
track_status, track_cancel. Errors say
what was wrong and what is valid. Agent file access is limited to the project
folder and paths the person approved in
`~/Library/Application Support/kompy/approved_paths.json`.

**Made for agents that cannot watch or listen:**

- **Frames:** `render_frame` by frame, seconds, bars and beats, or marker,
  with region zoom at full resolution; `contact_sheet` gives a labeled grid
  over a time range.
- **Check report:** `check` lists issues, each with a time, an element and a
  suggested fix:
  - blank, frozen and jumpy frames, unsafe flashing (WCAG 2.3.1), boredom
  - cropped, overlapping or low-contrast text
  - style-lock rules
  - sync offsets to markers in ms
  - audio loudness, true peak, clipping, clicks, music masking the voice,
    silence
- **One clock:**
  - named markers on a seconds, frames and bars-and-beats timeline
  - keyframes and audio clips that move with their marker (`move_marker`)
  - spring and overshoot easing, and multi-sample motion blur
- **Sound:**
  - voice, music and SFX clips mixed through ffmpeg, with the music ducked
    under the voice (sidechain)
  - one-step voice clean-up (`clean_voice`)
  - playback and line-by-line recording in the app
  - `transcribe` and a script check when whisper.cpp is installed
- **Working with people:**
  - comments pinned to a time and a node
  - locks the agent cannot remove
  - named versions to restore or compare (`save_version`,
    `restore_version`)
- **Layouts and characters:**
  - 16:9 and 9:16 from one project, with per-layout overrides
  - SVG character sheets with poses, blinks, mouth shapes and contact
    points other layers can follow
- **Reference matching:** `analyze_reference` returns shot lengths, pacing,
  palette and scale changes from a reference video.

**Export:** H.264, H.265, AV1, VP9, ProRes 422/422 HQ/4444 (with alpha),
DNxHR LB/SQ/HQ/HQX/444 in MP4, MOV, MKV or WebM; PNG, JPEG, TIFF, OpenEXR
and WebP sequences; animated GIF. Settings for size, frame rate, quality or
bitrate, bit depth, chroma subsampling and alpha, validated before anything
starts. Hardware encoders (VideoToolbox) are used when available.

## Install

On macOS (Apple Silicon), one command builds and installs Kompy from
source:

```
curl -fsSL https://raw.githubusercontent.com/nidheesh-m-vakharia/kompy/main/scripts/install.sh | bash
```

It installs anything the build needs that is missing (Rust through rustup;
ffmpeg and librsvg through Homebrew), keeps a clone in
`~/.local/share/kompy/src`, and puts `Kompy.app` in `/Applications` and the
`kompy` CLI in `~/.local/bin`. The first build takes a few minutes. Run the
same command again to update. To uninstall, delete
`/Applications/Kompy.app`, `~/.local/bin/kompy` and `~/.local/share/kompy`.

From a checkout, `scripts/install-macos.sh` does the build-and-install step
alone.

## Build and run

Requires Rust 1.100+ and `ffmpeg`/`ffprobe` on `PATH` (for video input and
export; images work without them).

```
cargo run --release -p kompy-app -- path/to/project.kompy   # the editor
cargo run --release -p kompy                                 # the CLI (prints usage)
cargo test --workspace
```

CLI:

```
kompy render <project> --node <id|name> [--frame N] [--scale S] -o out.png
kompy export <project> --node <id|name> --out file.mov --codec prores_4444
kompy encoders
kompy mcp [--project <dir>]        stdio bridge to the running app
kompy mcp --headless <dir>         MCP server without the app
```

## Connecting an agent

With the editor running, point an MCP client at the stdio bridge. For Claude
Code:

```
claude mcp add kompy -- /path/to/target/release/kompy mcp
```

The bridge finds the running app's socket (pass `--project DIR` if several
projects are open). The agent's edits appear live, are marked with a sparkle
icon and "Edited by agent", and can be undone by the person.

Without the app (scripts, CI, servers):

```
claude mcp add kompy -- /path/to/target/release/kompy mcp --headless /path/to/project.kompy
```

## Shortcuts

| Keys | Action |
| --- | --- |
| Cmd-K | Command palette |
| Cmd-Z / Shift-Cmd-Z | Undo / redo |
| Cmd-S | Save |
| Cmd-I | Import media |
| Cmd-E | Export |
| Cmd-D | Duplicate selection |
| Cmd-A | Select all |
| Cmd-B | Toggle bypass |
| Cmd-1 / Cmd-2 / Cmd-3 | Graph / split / viewer |
| Cmd-0 | Fit viewer |
| Delete | Delete selection |
| Space | Play / pause (hold and drag to pan) |
| Left / Right (Shift) | Step 1 (10) frames |
| Home / End | First / last frame |
| F | Frame all nodes |
| 1 | Connect selection to the viewer |
| Tab | Cycle graph, split, viewer |
| Esc | Clear selection |

## Project format

A project is a folder with a versioned, pretty-printed `project.json` that
diffs cleanly in git: stable random ids, rational frame rates
(`{"num": 24000, "den": 1001}`), media paths relative to the folder, schema
migrations, atomic saves and autosave. `.cache/` is disposable.

## Contributing

Issues and pull requests are welcome. See [CONTRIBUTING.md](CONTRIBUTING.md).

## License

MIT OR Apache-2.0 (see `LICENSE-MIT`, `LICENSE-APACHE`). Third-party assets
are listed in [THIRD_PARTY.md](THIRD_PARTY.md).

Kompy does not bundle FFmpeg; it runs the `ffmpeg` it finds on `PATH` (or
`KOMPY_FFMPEG`). Homebrew's FFmpeg is GPL because it links x264 and x265;
anyone redistributing Kompy together with an FFmpeg build must follow that
build's license.
