# Contributing to Kompy

Thanks for helping. A few things keep the project easy to work on:

- Build and test before sending a change: `cargo build --workspace` and
  `cargo test --workspace`. Render, agent and CLI tests need a GPU (Metal on
  macOS); video and export tests need `ffmpeg` on `PATH`.
- Every edit to a project goes through a typed `Command` and `Session::apply`
  in `kompy-core`. The UI and the agent must not change project state any
  other way.
- A new effect is a folder in `crates/render/nodes/<kind>/` with a
  `manifest.json` and a `shader.wgsl`; no core changes are needed. Add a
  golden image in `crates/render/tests/golden/` (`KOMPY_BLESS=1` writes it)
  and check it by eye.
- Pixel work belongs on the GPU (WGSL). Working images are linear light,
  premultiplied alpha.
- UI: grayscale only (Radix Colors gray), Raycast icons, and the
  `gpui_ce_components` library for controls.
- Docs are plain ASCII.

By contributing you agree that your work is licensed under MIT OR
Apache-2.0, like the rest of the project.
