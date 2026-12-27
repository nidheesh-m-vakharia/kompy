//! Color: media inputs whose color space Kompy had to assume. Kompy works in
//! linear ACEScg and converts each input from the space its file declares;
//! untagged video is taken as Rec.709, which is wrong for log footage that
//! lost its tags (it looks flat and gray).

use anyhow::Result;

use super::{CheckReport, Ctx, Severity, element};

pub fn check(ctx: &Ctx, report: &mut CheckReport) -> Result<()> {
    let mut inputs = serde_json::Map::new();
    for n in ctx.nodes() {
        let Some(found) = kompy_render::color::input_color(ctx.dir.as_deref(), n) else { continue };
        let at = n.time.map_or(ctx.start, |t| t.start.max(ctx.start));
        match found {
            Ok(c) => {
                inputs.insert(element(n), c.to_json());
                if c.assumed {
                    report.issues.push(ctx.issue(
                        at,
                        None,
                        element(n),
                        "colorspace_assumed",
                        Severity::Warning,
                        format!(
                            "the file does not say what color space it is in, so it is taken as transfer {} with gamut {}",
                            c.space.transfer.name(),
                            c.space.gamut.name()
                        ),
                        "if the picture looks flat or the colors are off, set the node's input_transfer (e.g. sony_slog3, arri_logc4, apple_log) and input_gamut (e.g. sony_sgamut3_cine, arri_wide_gamut_4, rec2020) to the camera's format".into(),
                    ));
                }
            }
            Err(e) => {
                inputs.insert(element(n), serde_json::json!({"error": format!("{e:#}")}));
            }
        }
    }
    report.sections.insert("color".into(), serde_json::json!({"working_space": "ACEScg (linear, AP1)", "inputs": inputs}));
    Ok(())
}
