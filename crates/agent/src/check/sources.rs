//! Sources: strips whose window runs past the end of their media, or starts
//! before its first frame. Outside the media the strip shows nothing, so
//! this names the cause when the picture goes blank (or, for older
//! renders, froze) inside a strip.

use anyhow::Result;
use kompy_core::{Node, Project};

use super::{CheckReport, Ctx, Severity, element};

/// The video or image-sequence node a strip plays, following `source`
/// inputs through effects and transforms.
fn media_of<'a>(p: &'a Project, strip: &Node) -> Option<&'a Node> {
    let mut n = p.nodes.get(&strip.inputs.get("source")?.node)?;
    for _ in 0..16 {
        if matches!(n.kind.as_str(), "video" | "image_sequence") {
            return Some(n);
        }
        n = p.nodes.get(&n.inputs.get("source")?.node)?;
    }
    None
}

/// The media's length in project frames.
fn length(ctx: &Ctx, media: &Node) -> Option<i64> {
    let file = media.param_at("file", 0.0)?.as_str()?.to_string();
    if file.is_empty() {
        return None;
    }
    let fps = ctx.project.settings.frame_rate.as_f64();
    let path = kompy_render::resolve_media(ctx.dir.as_deref(), &file);
    match media.kind.as_str() {
        "video" => {
            let info = kompy_media::video::probe(&path).ok()?;
            Some((info.frames as f64 * fps / info.fps_f64().max(1e-6)).round() as i64)
        }
        _ => {
            let (_, last) = kompy_media::video::sequence_range(&path)?;
            let first = media.param_at("start_frame", 0.0).and_then(|v| v.as_f64()).unwrap_or(0.0) as i64;
            Some(last - first + 1)
        }
    }
}

/// Drops `frozen` issues on `media` that start inside `range`: the empty
/// strip explains them.
fn explained(report: &mut CheckReport, media: &Node, range: std::ops::Range<i64>) {
    let who = element(media);
    report.issues.retain(|i| !(i.kind == "frozen" && i.element == who && range.contains(&i.frame)));
}

pub fn check(ctx: &Ctx, report: &mut CheckReport) -> Result<()> {
    let p = &ctx.project;
    for strip in ctx.nodes().filter(|n| n.kind == "strip") {
        let (Some(t), Some(media)) = (strip.time, media_of(p, strip)) else { continue };
        let Some(len) = length(ctx, media) else { continue };
        // The media frame each strip frame shows (offset, speed and the
        // media's own offset); outside 0..len there is nothing.
        let media_offset = media.time.map_or(0, |m| m.offset);
        let shows = |f: i64| (0..len).contains(&(strip.strip_source_frame(f) - media_offset));
        let Some(first) = (t.start..t.end).find(|f| shows(*f)) else { continue };
        if first > t.start {
            explained(report, media, t.start..first);
            report.issues.push(ctx.issue(
                t.start,
                Some(first - 1),
                element(strip),
                "source_not_started",
                Severity::Warning,
                format!("the strip starts at frame {} but shows {} only from frame {first}; it shows nothing until then", t.start, element(media)),
                format!("start the strip at {first}, or slip it (slip_strip) so the media plays from its first frame"),
            ));
        }
        if let Some(ends) = (first..t.end).find(|f| !shows(*f)) {
            explained(report, media, ends - 1..t.end);
            report.issues.push(ctx.issue(
                ends,
                Some(t.end - 1),
                element(strip),
                "source_ended",
                Severity::Warning,
                format!(
                    "{} runs out at frame {ends} but the strip lasts until {}; the strip shows nothing for the last {} frames",
                    element(media),
                    t.end,
                    t.end - ends
                ),
                format!("end the strip at {ends} (set_time_range end or ripple_trim), or start the media earlier in it (slip_strip, add_layer source_in)"),
            ));
        }
    }
    Ok(())
}
