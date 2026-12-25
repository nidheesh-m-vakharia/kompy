//! `kompy contact-sheet`, `kompy check`, `kompy analyze-reference`.
//!
//! Times on the command line: `42` (frame), `1.5s` (seconds), `3:2`
//! (bar:beat at the project tempo) or `@doc_lands` (a marker).

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Context, Result};
use kompy_agent::check::CheckOptions;
use kompy_agent::frames::{SheetArg, TimeSpec};
use kompy_core::Session;
use kompy_render::{Gpu, Renderer};

use crate::flag;

pub fn time_spec(s: &str) -> Result<TimeSpec> {
    let mut t = TimeSpec::default();
    if let Some(m) = s.strip_prefix('@') {
        t.marker = Some(m.to_string());
    } else if s.contains(':') {
        t.bars_beats = Some(s.to_string());
    } else if let Some(secs) = s.strip_suffix('s') {
        t.time = Some(secs.parse().with_context(|| format!("{s:?} is not a time; use 42, 1.5s, 3:2 or @marker"))?);
    } else {
        t.frame = Some(s.parse().with_context(|| format!("{s:?} is not a time; use 42, 1.5s, 3:2 or @marker"))?);
    }
    Ok(t)
}

fn open(args: &[String]) -> Result<(PathBuf, Arc<kompy_core::Project>, kompy_agent::RenderFn, String)> {
    let dir = PathBuf::from(args.first().context("missing <project-dir>")?);
    let gpu = Gpu::headless()?;
    let catalog = Renderer::new(gpu.clone())?.catalog().clone();
    let session = Session::open(catalog, &dir)?;
    let project = Arc::new(session.project().clone());
    let node = match flag(args, "--node") {
        Some(n) => project.find(n).map(|n| n.id.clone()).with_context(|| format!("no node with id or name {n:?}"))?,
        None => project
            .nodes
            .values()
            .find(|n| n.kind == "viewer" && !n.inputs.is_empty())
            .map(|n| n.id.clone())
            .context("no --node given and no connected viewer node; pass --node <id|name>")?,
    };
    Ok((dir, project, kompy_agent::gpu_render_fn(gpu)?, node))
}

pub fn contact_sheet(args: &[String]) -> Result<()> {
    let (dir, project, render, node) = open(args)?;
    let out = PathBuf::from(flag(args, "-o").context("missing -o <sheet.png>")?);
    let num = |name: &str| flag(args, name).map(|v| v.parse::<i64>().with_context(|| format!("{name} must be a number"))).transpose();
    let a = SheetArg {
        node: Some(node),
        start: flag(args, "--start").map(time_spec).transpose()?.unwrap_or_default(),
        end: flag(args, "--end").map(time_spec).transpose()?.unwrap_or_default(),
        step: num("--step")?,
        columns: num("--columns")?.map(|v| v as u32),
        thumb_width: num("--thumb-width")?.map(|v| v as u32),
    };
    let t = std::time::Instant::now();
    let sheet = kompy_agent::frames::contact_sheet(&render, project, Some(dir), a.node.as_deref().unwrap(), &a)?;
    sheet.image.save(&out).with_context(|| format!("writing {}", out.display()))?;
    eprintln!("{} cells in {:?} -> {}", sheet.frames.len(), t.elapsed(), out.display());
    Ok(())
}

pub fn check(args: &[String]) -> Result<()> {
    let (dir, project, render, node) = open(args)?;
    let opts = CheckOptions {
        start: flag(args, "--start").map(time_spec).transpose()?.unwrap_or_default(),
        end: flag(args, "--end").map(time_spec).transpose()?.unwrap_or_default(),
        ..Default::default()
    };
    let report = kompy_agent::check::run(&render, project, Some(dir), &node, opts)?;
    if args.iter().any(|a| a == "--json") {
        println!("{}", serde_json::to_string_pretty(&report)?);
        return Ok(());
    }
    println!("checked {} frames of {} ({}..={})", report.frames_checked, report.node, report.start_frame, report.end_frame);
    if report.issues.is_empty() {
        println!("no issues");
    }
    for i in &report.issues {
        let span = i.end_frame.map(|e| format!("-{e}")).unwrap_or_default();
        println!("{:?} {:>7.3}s f{}{span} [{}] {}: {}\n    fix: {}", i.severity, i.time_s, i.frame, i.kind, i.element, i.message, i.fix);
    }
    Ok(())
}

pub fn analyze_reference(args: &[String]) -> Result<()> {
    let file = PathBuf::from(args.first().context("missing <video>")?);
    let threshold = flag(args, "--cut-threshold").map(|v| v.parse::<f32>()).transpose().context("--cut-threshold must be a number")?;
    let r = kompy_media::analysis::analyze_reference(&file, threshold.unwrap_or(0.4))?;
    println!("{}", serde_json::to_string_pretty(&r)?);
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn parses_cli_times() {
        assert_eq!(super::time_spec("42").unwrap().frame, Some(42));
        assert_eq!(super::time_spec("1.5s").unwrap().time, Some(1.5));
        assert_eq!(super::time_spec("3:2").unwrap().bars_beats.as_deref(), Some("3:2"));
        assert_eq!(super::time_spec("@doc_lands").unwrap().marker.as_deref(), Some("doc_lands"));
        assert!(super::time_spec("soon").is_err());
    }
}
