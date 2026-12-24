# Kompy

A local, node-based compositor in Rust: a node graph like Nuke or Fusion,
layers and keyframes like After Effects, and a Figma-style UI. A person and an
AI agent (over MCP) edit the same live project. Everything runs locally: no
accounts, telemetry, cloud or network listeners.

Status: early. See [DESIGN.md](DESIGN.md) for the architecture and the
current state of each milestone.

## Build

Requires Rust 1.100+ and, for video, `ffmpeg` on `PATH`.

```
cargo run --release -p kompy-app
cargo test --workspace
```

Currently developed on macOS (Apple Silicon).

## License

MIT OR Apache-2.0.
