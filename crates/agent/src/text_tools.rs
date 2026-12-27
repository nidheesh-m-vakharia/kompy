//! Font and text-layout tools: list installed fonts and measure text the way
//! the renderer lays it out. A child of `server`; merged into its router.

use kompy_render::sources::{Face, STRETCHES, WEIGHTS, with_text_system};
use rmcp::handler::server::wrapper::Parameters;
use rmcp::{tool, tool_router};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::json;

use super::{KompyServer, ToolResult, fail, ok_json};

#[derive(Deserialize, JsonSchema)]
pub struct ListFontsArg {
    /// Only families whose name contains this (case-insensitive), e.g. "avenir".
    #[serde(default)]
    pub query: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
pub struct MeasureTextArg {
    pub text: String,
    /// Family name as for a text node's `font` ("" for the system sans).
    #[serde(default)]
    pub font: String,
    /// Project pixels (a text node's font_size).
    pub font_size: f64,
    /// thin, extra_light, light, regular (default), medium, semibold, bold, extra_bold, black.
    #[serde(default)]
    pub weight: Option<String>,
    /// normal (default) or italic.
    #[serde(default)]
    pub style: Option<String>,
    /// ultra_condensed ... normal (default) ... ultra_expanded.
    #[serde(default)]
    pub stretch: Option<String>,
    /// Extra pixels between letters (default 0).
    #[serde(default)]
    pub tracking: Option<f64>,
    /// Multiple of font_size (default 1.2).
    #[serde(default)]
    pub line_height: Option<f64>,
    /// left, center (default) or right: which point of the first baseline is the anchor.
    #[serde(default)]
    pub align: Option<String>,
}

fn pick(name: &str, value: Option<&str>, options: &[&str], default: usize) -> Result<usize, String> {
    match value {
        None => Ok(default),
        Some(v) => options.iter().position(|o| *o == v).ok_or_else(|| format!("{name} {v:?} is not one of: {}", options.join(", "))),
    }
}

/// Whether a text node's font family is installed (generic names count).
pub(crate) fn font_installed(family: &str) -> bool {
    with_text_system(|ts| ts.has_family(family))
}

#[tool_router(router = text_router, vis = "pub(crate)")]
impl KompyServer {
    #[tool(description = "List installed font families with their faces (weight 100-900, style, width), for a text node's font, weight, style and stretch params. Pass query to filter by name.")]
    async fn list_fonts(&self, Parameters(a): Parameters<ListFontsArg>) -> ToolResult {
        let families = with_text_system(|ts| ts.families(a.query.as_deref().unwrap_or("")));
        ok_json(json!({"count": families.len(), "families": families}))
    }

    #[tool(description = "Measure text exactly as a text node lays it out (same shaping and fonts as the renderer): advance width, height (lines x line height), line count, and ink bounds [left, top, right, bottom] relative to the anchor point on the first baseline (y down), all in project pixels. Use it to size pills, bubbles and underlines to text.")]
    async fn measure_text(&self, Parameters(a): Parameters<MeasureTextArg>) -> ToolResult {
        let face = (|| -> Result<(u16, bool, u16, i32), String> {
            let w = pick("weight", a.weight.as_deref(), &WEIGHTS, 3)?;
            let it = pick("style", a.style.as_deref(), &["normal", "italic"], 0)?;
            let st = pick("stretch", a.stretch.as_deref(), &STRETCHES, 4)?;
            let al = pick("align", a.align.as_deref(), &["left", "center", "right"], 1)?;
            Ok(((w as u16 + 1) * 100, it == 1, st as u16 + 1, al as i32))
        })();
        let (weight, italic, stretch, align) = match face {
            Ok(f) => f,
            Err(e) => return fail(e),
        };
        if !(a.font_size > 0.0) {
            return fail("font_size must be greater than 0");
        }
        let installed = font_installed(&a.font);
        let m = with_text_system(|ts| {
            ts.measure(
                &a.text,
                Face { family: &a.font, weight, italic, stretch },
                a.font_size as f32,
                align,
                a.tracking.unwrap_or(0.0) as f32,
                a.line_height.unwrap_or(1.2) as f32,
            )
        });
        let mut out = json!(m);
        if !installed {
            out["warning"] = json!(format!("font {:?} is not installed; measured with the fallback the renderer would use (see list_fonts)", a.font));
        }
        ok_json(out)
    }
}
