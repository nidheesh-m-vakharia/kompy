//! Sync: how far each keyframe and layer edge near a marker is from it.

use anyhow::Result;
use serde_json::json;

use super::{CheckReport, Ctx, Severity, element};

pub fn check(ctx: &Ctx, report: &mut CheckReport) -> Result<()> {
    let fps = ctx.project.settings.frame_rate.as_f64();
    let win = ctx.opts.sync_window;
    let mut hits = Vec::new();
    for (name, marker) in &ctx.project.markers {
        for n in ctx.project.nodes.values() {
            // (what, frame) pairs: every keyframe and the layer's in/out points.
            let mut events: Vec<(String, i64)> =
                n.params.iter().flat_map(|(p, v)| v.keys().iter().map(move |k| (format!("{p} key"), k.frame))).collect();
            if let Some(t) = n.time {
                events.push(("in point".into(), t.start));
                events.push(("out point".into(), t.end));
            }
            for (what, frame) in events {
                let d = frame - marker.frame;
                if d.abs() > win {
                    continue;
                }
                let ms = (d as f64 / fps * 1000.0).round();
                hits.push(json!({ "marker": name, "element": element(n), "event": what, "frame": frame, "offset_ms": ms }));
                if d != 0 && (ctx.start..=ctx.end).contains(&frame) {
                    report.issues.push(ctx.issue(
                        frame,
                        None,
                        element(n),
                        "sync",
                        Severity::Info,
                        format!("{} {what} is {} ms {} marker {name}", n.name, ms.abs(), if d > 0 { "after" } else { "before" }),
                        format!("move it to frame {} to land on {name}", marker.frame),
                    ));
                }
            }
        }
    }
    report.sections.insert("sync".into(), json!({ "window_frames": win, "near_markers": hits }));
    Ok(())
}
