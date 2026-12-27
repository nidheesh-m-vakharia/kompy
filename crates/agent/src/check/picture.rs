//! Picture checks over the analyzed frames: blank, frozen, flashing,
//! abrupt changes and boredom.

use anyhow::Result;
use serde_json::json;

use super::{CheckReport, Ctx, FrameSample, Severity, element, runs};

fn mean_change(a: &FrameSample, b: &FrameSample) -> f64 {
    a.lum.iter().zip(&b.lum).map(|(x, y)| (x - y).abs() as f64).sum::<f64>() / a.lum.len().max(1) as f64
}

fn std_dev(lum: &[f32]) -> f64 {
    let n = lum.len().max(1) as f64;
    let mean = lum.iter().map(|v| *v as f64).sum::<f64>() / n;
    (lum.iter().map(|v| (*v as f64 - mean).powi(2)).sum::<f64>() / n).sqrt()
}

/// +1 for a WCAG luminance increase over enough of the frame, -1 for a
/// decrease, 0 otherwise.
fn transition(a: &FrameSample, b: &FrameSample, delta: f32, area: f64) -> i32 {
    let (mut up, mut down) = (0usize, 0usize);
    for (x, y) in a.lum.iter().zip(&b.lum) {
        if x.min(*y) >= 0.8 {
            continue;
        }
        if y - x >= delta {
            up += 1;
        } else if x - y >= delta {
            down += 1;
        }
    }
    let n = a.lum.len().max(1) as f64;
    if up as f64 / n >= area {
        1
    } else if down as f64 / n >= area {
        -1
    } else {
        0
    }
}

/// Flashes (pairs of opposing transitions) among transitions, merging
/// repeats of the same direction.
fn flashes(transitions: &[i32]) -> usize {
    let mut seq: Vec<i32> = Vec::new();
    for &t in transitions.iter().filter(|t| **t != 0) {
        if seq.last() != Some(&t) {
            seq.push(t);
        }
    }
    seq.len() / 2
}

pub fn check(ctx: &Ctx, report: &mut CheckReport) -> Result<()> {
    let o = &ctx.opts;
    let f = &ctx.frames;
    let fps = ctx.project.settings.frame_rate.as_f64();

    // Blank frames.
    let blank: Vec<i64> = f.iter().filter(|s| std_dev(&s.lum) < o.blank_std).map(|s| s.frame).collect();
    for (a, b) in runs(&blank) {
        report.issues.push(ctx.issue(
            a,
            Some(b),
            "frame",
            "blank",
            Severity::Warning,
            format!("{} blank frame(s): the picture is one flat color", b - a + 1),
            "check that the content is connected, inside its time range, and not fully masked or transparent".into(),
        ));
    }

    let change: Vec<f64> = f.windows(2).map(|w| mean_change(&w[0], &w[1])).collect();

    // Frozen while something upstream animates.
    let still: Vec<i64> = change.iter().enumerate().filter(|(_, c)| **c < o.frozen_change).map(|(i, _)| f[i + 1].frame).collect();
    for (a, b) in runs(&still) {
        let (a, b) = (a - 1, b);
        if b - a + 1 < o.frozen_frames {
            continue;
        }
        let animated = ctx.nodes().find(|n| {
            let keyed = n.params.values().any(|p| {
                let k = p.keys();
                k.len() >= 2 && k.windows(2).any(|w| w[0].value != w[1].value && w[0].frame < b && w[1].frame > a)
            });
            let video = n.kind == "video" && n.visible_at(a) && n.visible_at(b);
            // Expression-driven params count as animated.
            let scripted = n.params.values().any(|p| p.expression().is_some());
            keyed || video || scripted
        });
        if let Some(n) = animated {
            report.issues.push(ctx.issue(
                a,
                Some(b),
                element(n),
                "frozen",
                Severity::Warning,
                format!("the picture does not change for {} frames while {} is animated", b - a + 1, n.name),
                format!(
                    "make sure {} reaches the output here (connected, not bypassed, inside its time range, not hidden behind another layer); for video, also check it has not run out (see any source_ended issue)",
                    n.name
                ),
            ));
        }
    }

    // Boredom: long stretches without meaningful change.
    let calm: Vec<i64> = change.iter().enumerate().filter(|(_, c)| **c < o.boredom_change).map(|(i, _)| f[i + 1].frame).collect();
    for (a, b) in runs(&calm) {
        let secs = (b - a + 2) as f64 / fps;
        if secs > o.boredom_seconds {
            report.issues.push(ctx.issue(
                a - 1,
                Some(b),
                "frame",
                "boredom",
                Severity::Info,
                format!("the composition holds without meaningful change for {secs:.1} s"),
                "add movement, a cut or a change of scale here, or shorten the hold".into(),
            ));
        }
    }

    // Abrupt changes not explained by a marker or a layer edge.
    let edges: Vec<i64> = ctx
        .project
        .markers
        .values()
        .map(|m| m.frame)
        .chain(ctx.nodes().filter_map(|n| n.time).flat_map(|t| [t.start, t.end]))
        .collect();
    let mut cuts = Vec::new();
    for (i, c) in change.iter().enumerate() {
        if *c > o.cut_change {
            let frame = f[i + 1].frame;
            let explained = edges.iter().any(|e| (e - frame).abs() <= o.cut_tolerance);
            cuts.push(json!({ "frame": frame, "change": (c * 1000.0).round() / 1000.0, "at_marker_or_edge": explained }));
            if !explained {
                report.issues.push(ctx.issue(
                    frame,
                    None,
                    "frame",
                    "jumpy_cut",
                    Severity::Warning,
                    format!("abrupt picture change (mean luminance change {c:.2}) with no marker or layer edge nearby"),
                    "if this is meant to be a cut, put a marker on it; otherwise ease the change over a few frames".into(),
                ));
            }
        }
    }

    // Flashing: more than N flashes in any one-second window.
    let trans: Vec<i32> = f.windows(2).map(|w| transition(&w[0], &w[1], o.flash_delta as f32, o.flash_area)).collect();
    let win = fps.round().max(1.0) as usize;
    let mut flagged: Vec<i64> = Vec::new();
    let mut worst = 0;
    for start in 0..trans.len() {
        let end = (start + win).min(trans.len());
        let n = flashes(&trans[start..end]);
        worst = worst.max(n);
        if n > o.flash_max_per_second as usize {
            flagged.extend((start..end).map(|i| f[i + 1].frame));
        }
        if end == trans.len() {
            break;
        }
    }
    flagged.sort();
    flagged.dedup();
    for (a, b) in runs(&flagged) {
        report.issues.push(ctx.issue(
            a,
            Some(b),
            "frame",
            "flashing",
            Severity::Error,
            format!(
                "more than {} flashes in one second (WCAG 2.3.1 general flash threshold); this can trigger seizures",
                o.flash_max_per_second
            ),
            "slow the flashing to 3 per second or fewer, reduce the brightness swing below 10%, or limit it to under a quarter of the frame".into(),
        ));
    }

    let mean = if change.is_empty() { 0.0 } else { change.iter().sum::<f64>() / change.len() as f64 };
    report.sections.insert(
        "picture".into(),
        json!({
            "mean_change_per_frame": (mean * 10000.0).round() / 10000.0,
            "most_flashes_in_one_second": worst,
            "large_changes": cuts,
        }),
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::flashes;

    #[test]
    fn flashes_count_opposing_pairs() {
        assert_eq!(flashes(&[1, 0, -1, 0, 1, -1]), 2);
        assert_eq!(flashes(&[1, 1, 1, 0]), 0);
        assert_eq!(flashes(&[1, -1, 1, -1, 1, -1, 1, -1]), 4);
    }
}
