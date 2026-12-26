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

## In flight (two worktree branches, being built by other agents)
1. Shader effects: GLSL (ShaderToy-style) / WGSL effect files with a
   `// @kompy` / `// @param` header become node kinds `fx.<name>`
   (filters with inputs, generators without), built-in examples, user
   library and project effects/ folders, hot reload, in-app code editor,
   MCP list/create/update_effect. Branch: worktree-agent-afbfbd2c8ece02f04.
2. JavaScript expressions on any param (After Effects style; new
   kompy-script crate, Param expression variant, inspector toggle,
   set_expression tool, docs/expressions.md). Branch:
   worktree-agent-a9210c8ee4c7a3441.
A branch is finished when its worktree is clean, its last commit is the
feature commit, and its private target dir (~/projects/kompy-target-fx or
kompy-target-expr) has been deleted.

## To do when they finish
- Merge each into main (conflicts so far have been additive: keep both
  sides; watch server.rs router sums, core model fields, inspector rows).
- Make sure fx nodes and expression params work together (an expression
  on an fx param), add a test, run all tests, rebuild release app + CLI,
  launch to check for a clean log.
- Update README features and DESIGN status; remove worktrees and branches
  (`git worktree remove --force`, `git branch -D`).
- Known gaps worth doing next: comment reply box in the app, audio
  drag-and-drop import, viewer handles reading layout overrides, check
  text bounds ignoring downstream transforms, `follow` only on transform.
