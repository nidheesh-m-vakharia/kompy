//! Audio section of the check report: the project mix's loudness and peaks,
//! clipped or clicking clips, music masking the voice, silences and missing
//! markers (analysis in `kompy_media::audio`). Skipped when the project has
//! no audio clips.

use kompy_media::audio::{Targets, check_project};

use super::{CheckReport, Ctx, Issue, Severity};

pub fn check(ctx: &Ctx, report: &mut CheckReport) -> anyhow::Result<()> {
    if ctx.project.audio.is_empty() {
        return Ok(());
    }
    let work = match &ctx.dir {
        Some(d) => d.join(kompy_core::file::CACHE_DIR),
        None => std::env::temp_dir().join("kompy-check-audio"),
    };
    std::fs::create_dir_all(&work)?;
    let audio = check_project(&ctx.project, ctx.dir.as_deref(), &work, &Targets::default())?;
    let fps = ctx.project.settings.frame_rate.as_f64();
    for i in &audio.issues {
        let frame = (i.time_s * fps).round() as i64;
        // Only issues inside the checked range.
        if frame < ctx.start || frame > ctx.end {
            continue;
        }
        let severity = match i.kind.as_str() {
            "clipping" | "true_peak" | "masked_voice" => Severity::Error,
            "silence" | "missing_marker" => Severity::Info,
            _ => Severity::Warning,
        };
        report.issues.push(Issue {
            time_s: i.time_s,
            frame,
            end_frame: None,
            element: i.element.clone(),
            kind: format!("audio_{}", i.kind),
            severity,
            message: i.message.clone(),
            fix: i.fix.clone(),
        });
    }
    report.sections.insert("audio".into(), serde_json::to_value(&audio)?);
    Ok(())
}
