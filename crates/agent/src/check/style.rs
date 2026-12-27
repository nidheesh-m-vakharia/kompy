//! Style lock: the rules saved in `project.style`.

use std::collections::BTreeSet;

use anyhow::Result;
use kompy_core::{Param, ParamType, Value};

use super::{CheckReport, Ctx, Severity, element};

fn font_name(f: &str) -> &str {
    if f.trim().is_empty() { "system sans" } else { f.trim() }
}

pub fn check(ctx: &Ctx, report: &mut CheckReport) -> Result<()> {
    let rules = &ctx.project.style;
    if rules.is_empty() {
        return Ok(());
    }
    let catalog_kinds: Vec<_> = ctx.nodes().collect();
    for n in &catalog_kinds {
        if rules.forbidden_kinds.iter().any(|k| *k == n.kind) {
            let at = n.time.map_or(ctx.start, |t| t.start.max(ctx.start));
            report.issues.push(ctx.issue(
                at,
                None,
                element(n),
                "style_forbidden_kind",
                Severity::Warning,
                format!("{} is a {} node, which the style rules forbid", n.name, n.kind),
                format!("remove or bypass {}, or change the style rules", n.name),
            ));
        }
    }

    let texts: Vec<_> = catalog_kinds.iter().filter(|n| n.kind == "text").collect();
    let mut used = BTreeSet::new();
    for n in &texts {
        let font = n.param_at("font", 0.0).and_then(|v| v.as_str().map(String::from)).unwrap_or_default();
        used.insert(font_name(&font).to_string());
        if !rules.fonts.is_empty() && !rules.fonts.iter().any(|f| font_name(f).eq_ignore_ascii_case(font_name(&font))) {
            report.issues.push(ctx.issue(
                ctx.start,
                None,
                element(n),
                "style_font",
                Severity::Warning,
                format!("{} uses font {:?}, which is not in the style's fonts", n.name, font_name(&font)),
                format!("set font to one of: {}", rules.fonts.iter().map(|f| font_name(f)).collect::<Vec<_>>().join(", ")),
            ));
        }
    }
    if let Some(max) = rules.max_fonts
        && used.len() > max as usize
    {
        report.issues.push(ctx.issue(
            ctx.start,
            None,
            "project",
            "style_font_count",
            Severity::Warning,
            format!("{} fonts are used ({}); the style allows {max}", used.len(), used.iter().cloned().collect::<Vec<_>>().join(", ")),
            "use fewer font families".into(),
        ));
    }

    if !rules.palette.is_empty() {
        let catalog = kompy_render::kinds::load_kinds().ok().map(|k| kompy_render::kinds::catalog_of(&k));
        for n in &catalog_kinds {
            let Some(spec) = catalog.as_ref().and_then(|c| c.get(&n.kind).cloned()) else { continue };
            for ps in spec.params.iter().filter(|p| matches!(p.ty, ParamType::Color)) {
                // The authored (base) colors; an expression's output is not
                // sampled here.
                let values: Vec<(i64, Value)> = match n.params.get(&ps.name).map(Param::base) {
                    Some(Param::Static(v)) => vec![(ctx.start, v.clone())],
                    Some(Param::Animated { keys }) => keys.iter().map(|k| (k.frame, k.value.clone())).collect(),
                    _ => vec![(ctx.start, ps.default.clone())],
                };
                for (frame, v) in values {
                    let Some(c) = v.as_vec4() else { continue };
                    let nearest = rules
                        .palette
                        .iter()
                        .map(|p| ((c[0] - p[0]).powi(2) + (c[1] - p[1]).powi(2) + (c[2] - p[2]).powi(2)).sqrt())
                        .fold(f64::MAX, f64::min);
                    if nearest > rules.palette_tolerance {
                        report.issues.push(ctx.issue(
                            frame.clamp(ctx.start, ctx.end),
                            None,
                            element(n),
                            "style_color",
                            Severity::Warning,
                            format!("{}.{} is {:.3?}, not in the style palette (nearest is {nearest:.3} away)", n.name, ps.name, [c[0], c[1], c[2]]),
                            "use a palette color (linear ACEScg RGBA in project.style.palette)".into(),
                        ));
                    }
                }
            }
        }
    }
    Ok(())
}
