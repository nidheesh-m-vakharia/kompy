# Handoff (for a fresh agent)

Repo: ~/projects/kompy (Rust workspace, public at github.com/nidheesh-m-vakharia/kompy;
local main is ahead of origin, not pushed: ask the user before pushing).
Read README.md and DESIGN.md first (DESIGN section 12 = status per milestone).

## Rules that matter
- Every edit goes through core Command + Session::apply (UI and MCP alike).
- UI: grayscale only (Radix gray), Raycast icons, gpui_ce_components controls.
- Docs ASCII only. Commit messages end with the Co-Authored-By trailer.
- gpui-ce 0.3.0 with third_party/gpui_ce_macos patched (deadlock fix).
- Disk is tight: never share CARGO_TARGET_DIR between worktrees; delete
  private target dirs when done. `cargo test --workspace` must pass.
- The app can't be seen by agents (no Screen Recording). Verify UI by
  building, launching (`target/release/kompy-app <project>`), checking the
  log, and unit tests; drive it over MCP with `target/release/kompy mcp
  --project <dir>` (stdio bridge to the app's socket).

## State
Shader effects (fx.* nodes, docs/effects.md) and JavaScript expressions
(kompy-script, docs/expressions.md) are both merged; an expression on an fx
param is covered by fx_tests::expressions_drive_effect_params. No worktrees
in flight.

## Known gaps worth doing next
Comment reply box in the app, audio drag-and-drop import, viewer handles
reading layout overrides, check text bounds ignoring downstream transforms,
`follow` only on transform.
