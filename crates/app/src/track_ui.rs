//! Tracking from the app: a tracker node's Track buttons start a job on the
//! shared manager (agents use the same one), the inspector shows progress
//! while it runs, and the result lands as one undo step.

use std::time::Duration;

use gpui::Context;
use kompy_agent::{TrackInfo, TrackRequest, TrackState};
use kompy_core::Actor;

use crate::workspace::Workspace;

impl Workspace {
    /// Tracks every point in use on `node` from the playhead to the first
    /// (backward) or last frame.
    pub fn start_track(&mut self, node: &str, backward: bool, cx: &mut Context<Self>) {
        let Some(render) = self.agent_render.clone() else {
            self.flash("The renderer is not ready yet.", cx);
            return;
        };
        let last = self.project.settings.duration as i64 - 1;
        let from = self.frame.clamp(0, last);
        let to = if backward { 0 } else { last };
        if from == to {
            self.flash(if backward { "Already at the first frame" } else { "Already at the last frame" }, cx);
            return;
        }
        let req = TrackRequest { node: node.to_string(), tracks: vec![], from, to };
        match self.tracks.start(self.session.clone(), render, req, Actor::User) {
            Ok(id) => self.watch_track(id, cx),
            Err(e) => self.flash(e, cx),
        }
    }

    /// The job tracking `node` right now, if any.
    pub fn running_track(&self, node: &str) -> Option<TrackInfo> {
        self.tracks.list().into_iter().find(|j| j.node == node && j.state == TrackState::Running)
    }

    pub fn cancel_track(&mut self, id: u64) {
        self.tracks.cancel(id);
    }

    /// Repaints while a job runs (the inspector reads its progress) and
    /// reports how each point fared when it ends.
    fn watch_track(&mut self, id: u64, cx: &mut Context<Self>) {
        let tracks = self.tracks.clone();
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(100)).await;
                let Some(info) = tracks.info(id) else { break };
                let done = info.state != TrackState::Running;
                let _ = this.update(cx, |ws, cx| {
                    if done {
                        ws.flash(summary(&info), cx);
                    }
                    cx.notify();
                });
                if done {
                    break;
                }
            }
        })
        .detach();
    }
}

fn summary(info: &TrackInfo) -> String {
    let lost: Vec<String> = info.tracks.iter().filter_map(|t| t.lost_at.map(|f| format!("point {} lost at frame {f}", t.track))).collect();
    match &info.state {
        TrackState::Failed(e) => format!("Tracking failed: {e}"),
        TrackState::Cancelled => format!("Tracking stopped after {} frames", info.frames_done),
        _ if lost.is_empty() => format!("Tracked frames {} to {}", info.from, info.to),
        _ => format!("Tracked; {}: move the point there and track again", lost.join(", ")),
    }
}
