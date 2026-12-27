//! Tracking tools: follow a tracker node's points through its source. A
//! child of `server`; the work runs as a job in `crate::track`.

use kompy_core::Actor;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::{Peer, RoleServer, tool, tool_router};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::json;

use super::{JobArg, JobOptArg, KompyServer, ToolResult, client_name, fail, ok_json};
use crate::{TrackRequest, TrackState};

#[derive(Deserialize, JsonSchema)]
pub struct TrackPointsArg {
    /// The tracker node (id or name).
    pub node: String,
    /// Which points (1-4); omit for every point in use (the node's `tracks` param).
    #[serde(default)]
    pub tracks: Vec<usize>,
    /// Frame where the points are placed on their features (default 0).
    #[serde(default)]
    pub from: i64,
    /// Frame to track to, inclusive; before `from` tracks backward (default:
    /// the project's last frame).
    #[serde(default)]
    pub to: Option<i64>,
    /// Wait for the result (default true). With false, poll track_status.
    #[serde(default = "yes")]
    pub wait: bool,
}

fn yes() -> bool {
    true
}

#[tool_router(router = track_router, vis = "pub(crate)")]
impl KompyServer {
    #[tool(description = "Track points of a tracker node through its source: each point is matched (sub-pixel, normalized cross-correlation) from where it sits at `from` to `to`, and every tracked frame becomes a keyframe on track_N with its match score on confidence_N (0-1), applied as one undo step. A point stops at the first frame matching below the node's min_confidence (occluded or lost): lost_at says where, so you can move the point there and track again. Make layers follow with a Transform's follow \"Tracker:track_1\" or an expression param('Tracker', 'track_1').")]
    async fn track_points(&self, Parameters(a): Parameters<TrackPointsArg>, peer: Peer<RoleServer>) -> ToolResult {
        let to = a.to.unwrap_or_else(|| self.session.lock().project().settings.duration as i64 - 1);
        let req = TrackRequest { node: a.node, tracks: a.tracks, from: a.from, to };
        let id = match self.tracks.start(self.session.clone(), self.render.clone(), req, Actor::Agent(client_name(&peer))) {
            Ok(id) => id,
            Err(e) => return fail(e),
        };
        if !a.wait {
            return ok_json(json!({"job_id": id, "status": self.tracks.info(id)}));
        }
        let tracks = self.tracks.clone();
        match tokio::task::spawn_blocking(move || tracks.wait(id)).await {
            Ok(Some(info)) if matches!(info.state, TrackState::Failed(_)) => fail(serde_json::to_string_pretty(&info).unwrap()),
            Ok(Some(info)) => ok_json(json!(info)),
            Ok(None) => fail(format!("track job {id} vanished")),
            Err(e) => fail(format!("track job {id} panicked: {e}")),
        }
    }

    #[tool(description = "Progress of tracking jobs: frames done/total, state (running, done, cancelled, failed with reason) and, once finished, per point: frames tracked, last frame, lost_at, mean and min confidence.")]
    async fn track_status(&self, Parameters(a): Parameters<JobOptArg>) -> ToolResult {
        match a.job_id {
            Some(id) => match self.tracks.info(id) {
                Some(i) => ok_json(json!(i)),
                None => fail(format!("no track job {id}; jobs: {:?}", self.tracks.list().iter().map(|j| j.id).collect::<Vec<_>>())),
            },
            None => ok_json(json!(self.tracks.list())),
        }
    }

    #[tool(description = "Stop a running tracking job; the frames tracked so far are still applied.")]
    async fn track_cancel(&self, Parameters(a): Parameters<JobArg>) -> ToolResult {
        if self.tracks.cancel(a.job_id) { ok_json(json!({"cancelling": a.job_id})) } else { fail(format!("no track job {}", a.job_id)) }
    }
}
