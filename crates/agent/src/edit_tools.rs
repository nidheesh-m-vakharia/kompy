//! Editorial tools on strips: split, ripple delete and trim, slip, roll,
//! speed, reverse and freeze. Each wraps a `kompy_core::edit` operation
//! (one undo step). A child of `server`.

use kompy_core::edit::{self, Edge, EditResult};
use rmcp::handler::server::wrapper::Parameters;
use rmcp::{Peer, RoleServer, tool, tool_router};
use schemars::JsonSchema;
use serde::Deserialize;

use super::{KompyServer, ToolResult, fail};

#[derive(Deserialize, JsonSchema)]
pub struct StripArg {
    /// The strip (id or name): a layer of a stack.
    pub strip: String,
}

#[derive(Deserialize, JsonSchema)]
pub struct StripFrameArg {
    pub strip: String,
    /// A frame on the strip's stack clock.
    pub frame: i64,
}

#[derive(Deserialize, JsonSchema)]
pub struct RippleTrimArg {
    pub strip: String,
    /// "start" or "end".
    pub edge: String,
    /// Where that edge goes, on the stack's clock.
    pub frame: i64,
}

#[derive(Deserialize, JsonSchema)]
pub struct SlipArg {
    pub strip: String,
    /// Source frames to slip by: positive shows later source, negative earlier.
    pub frames: i64,
}

#[derive(Deserialize, JsonSchema)]
pub struct SpeedArg {
    pub strip: String,
    /// 1 normal, 0.5 half speed, 2 double, -1 reverse, 0 a freeze frame (-16 to 16).
    pub speed: f64,
    /// Source frame to show at the strip's start (default: unchanged).
    #[serde(default)]
    pub source_in: Option<i64>,
}

#[tool_router(router = edit_router, vis = "pub(crate)")]
impl KompyServer {
    fn apply_edit(&self, edit: impl FnOnce(&kompy_core::Project) -> EditResult, peer: &Peer<RoleServer>) -> ToolResult {
        let cmd = {
            let s = self.session.lock();
            edit(s.project())
        };
        match cmd {
            Ok(cmd) => self.apply_cmd(cmd, peer),
            Err(e) => fail(e),
        }
    }

    #[tool(description = "Split a strip at a frame into two strips that together show exactly what it did (the second starts at `frame`, same source, params and speed). One undo step.")]
    async fn split_strip(&self, Parameters(a): Parameters<StripFrameArg>, peer: Peer<RoleServer>) -> ToolResult {
        self.apply_edit(|p| edit::split(p, &a.strip, a.frame), &peer)
    }

    #[tool(description = "Delete a strip and close the gap: later strips on its stack move back by its length, and on a top-level stack so do markers and free audio clips after it (attached keys and clips move with their markers). Its source node stays in the graph. One undo step.")]
    async fn ripple_delete(&self, Parameters(a): Parameters<StripArg>, peer: Peer<RoleServer>) -> ToolResult {
        self.apply_edit(|p| edit::ripple_delete(p, &a.strip), &peer)
    }

    #[tool(description = "Move a strip's start or end to `frame` and move everything after it by the same amount, so no gap or overlap forms. Trimming the start keeps the strip where it begins and drops (or restores) source at its head. One undo step.")]
    async fn ripple_trim(&self, Parameters(a): Parameters<RippleTrimArg>, peer: Peer<RoleServer>) -> ToolResult {
        let edge = match a.edge.as_str() {
            "start" => Edge::Start,
            "end" => Edge::End,
            o => return fail(format!("edge {o:?} is invalid; use \"start\" or \"end\"")),
        };
        self.apply_edit(|p| edit::ripple_trim(p, &a.strip, edge, a.frame), &peer)
    }

    #[tool(description = "Slip the source inside a strip's window: the window stays put and every frame shows the source `frames` later (negative: earlier). One undo step.")]
    async fn slip_strip(&self, Parameters(a): Parameters<SlipArg>, peer: Peer<RoleServer>) -> ToolResult {
        self.apply_edit(|p| edit::slip(p, &a.strip, a.frames), &peer)
    }

    #[tool(description = "Roll the cut between a strip and the strip that starts where it ends (same stack) to `frame`: one gets longer, the other shorter, and both keep showing the same source at every frame they still cover. One undo step.")]
    async fn roll_cut(&self, Parameters(a): Parameters<StripFrameArg>, peer: Peer<RoleServer>) -> ToolResult {
        self.apply_edit(|p| edit::roll(p, &a.strip, a.frame), &peer)
    }

    #[tool(description = "Set a strip's playback speed: 1 normal, 0.5 slow motion, 2 fast, -1 reverse, 0 a freeze frame. The window stays; the frame shown at its start stays unless source_in names another. For a speed ramp, keyframe the strip's speed param instead. One undo step.")]
    async fn set_speed(&self, Parameters(a): Parameters<SpeedArg>, peer: Peer<RoleServer>) -> ToolResult {
        self.apply_edit(|p| edit::set_speed(p, &a.strip, a.speed, a.source_in), &peer)
    }

    #[tool(description = "Play a strip backward over the same frames: it starts on what was its last frame and ends on what was its first. One undo step.")]
    async fn reverse_strip(&self, Parameters(a): Parameters<StripArg>, peer: Peer<RoleServer>) -> ToolResult {
        self.apply_edit(|p| edit::reverse(p, &a.strip), &peer)
    }

    #[tool(description = "Freeze a strip from `frame` on: it is split there and the second part holds the frame that was showing at `frame`. One undo step.")]
    async fn freeze_frame(&self, Parameters(a): Parameters<StripFrameArg>, peer: Peer<RoleServer>) -> ToolResult {
        self.apply_edit(|p| edit::freeze(p, &a.strip, a.frame), &peer)
    }
}
