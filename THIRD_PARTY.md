# Third-party assets

## Raycast icons

`crates/app/assets/icons/*.svg` are rendered from the `@raycast/icons`
package (version 0.4.7, https://www.npmjs.com/package/@raycast/icons) by
Raycast Technologies Ltd., licensed under the MIT License.

## gpui_ce_macos (vendored)

`third_party/gpui_ce_macos` is gpui-ce's macOS platform crate, version
0.3.0 (https://github.com/gpui-ce/gpui-ce), Apache-2.0, with one change: a
fix for a deadlock when the first window opens. See DESIGN.md section 3.

## FFmpeg

Kompy runs an external `ffmpeg` binary; it does not bundle one. See
DESIGN.md section 9 for licensing notes.
