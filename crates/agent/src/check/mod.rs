//! `check`: a report an agent can act on, because it cannot watch the film.
//!
//! The picture is rendered once over the range at a small analysis size;
//! each section looks at those frames (or at the project) and adds issues,
//! each with a time, an element, a message and a suggested fix.
//!
//! Sections (one module each, run in order by [`run`]):
//! - [`picture`]: blank and frozen frames, flashing (WCAG 2.3.1), abrupt
//!   changes, boredom
//! - [`text`]: text cropped by the frame, overlapping text, low contrast
//! - [`style`]: the project's style-lock rules
//! - [`sync`]: keyframes and layer edges near markers, offsets in ms
//! - [`audio`]: mix loudness and peaks, clipping, clicks, masked voice,
//!   silences (when the project has audio clips)
//! - [`color`]: media whose color space had to be assumed
//! - [`sources`]: strips running past their media, or starting before it
//!
//! To add a section (audio, say): add a module with
//! `pub fn check(ctx: &Ctx, report: &mut CheckReport) -> anyhow::Result<()>`,
//! put its findings in `report.issues` and any summary data in
//! `report.sections["audio"]`, and add it to `run`.

pub mod audio;
pub mod color;
pub mod picture;
pub mod sources;
pub mod style;
pub mod sync;
pub mod text;

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Result, anyhow, bail};
use kompy_core::{Node, Project};
use kompy_media::encode::FrameEncoding;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::frames::TimeSpec;
use crate::{RenderFn, RenderJob};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Info,
    Warning,
    Error,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct Issue {
    /// Seconds from the start.
    pub time_s: f64,
    pub frame: i64,
    /// Last frame of the problem, when it spans several.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub end_frame: Option<i64>,
    /// The node (`name (id)`), marker or "frame" the issue is about.
    pub element: String,
    /// A short machine-readable kind, e.g. "blank", "flashing", "text_cropped".
    pub kind: String,
    pub severity: Severity,
    pub message: String,
    pub fix: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
pub struct CheckReport {
    pub node: String,
    pub start_frame: i64,
    pub end_frame: i64,
    pub frames_checked: usize,
    /// Most severe first, then by time.
    pub issues: Vec<Issue>,
    /// Per-section summaries (e.g. "sync": every key near a marker).
    pub sections: BTreeMap<String, serde_json::Value>,
}

/// What to check and the thresholds. Every field has a documented default.
#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[serde(default)]
pub struct CheckOptions {
    /// Node to check; defaults to the viewer's input.
    pub node: Option<String>,
    pub start: TimeSpec,
    pub end: TimeSpec,
    /// Analysis width in pixels (default 256). Flash and cut detection use
    /// every frame, so keep this small.
    pub analysis_width: u32,
    /// Blank: luminance standard deviation below this (default 0.004).
    pub blank_std: f64,
    /// Frozen: mean luminance change below this (default 0.0005) ...
    pub frozen_change: f64,
    /// ... for at least this many frames (default 12) while something
    /// upstream is animated.
    pub frozen_frames: i64,
    /// Abrupt change ("jumpy cut"): mean luminance change above this
    /// (default 0.15) not within `cut_tolerance` frames of a marker or a
    /// layer's in/out point.
    pub cut_change: f64,
    pub cut_tolerance: i64,
    /// Boredom: mean change below this (default 0.002) for longer than
    /// `boredom_seconds` (default 4).
    pub boredom_change: f64,
    pub boredom_seconds: f64,
    /// Flashing (WCAG 2.3.1 general flash): a transition is a relative
    /// luminance change of at least `flash_delta` (default 0.1) where the
    /// darker state is below 0.8, over at least `flash_area` of the frame
    /// (default 0.25); more than `flash_max_per_second` (default 3) flashes
    /// (pairs of opposing transitions) in any one second is an error.
    pub flash_delta: f64,
    pub flash_area: f64,
    pub flash_max_per_second: u32,
    /// Text contrast minimum (WCAG AA): 4.5, or 3.0 for text at least
    /// `large_text_px` (default 24) project pixels.
    pub min_contrast: f64,
    pub min_contrast_large: f64,
    pub large_text_px: f64,
    /// Text overlap: intersection above this share of the smaller box (0.1).
    pub overlap_share: f64,
    /// Sync: report keys and layer edges within this many frames of a
    /// marker (default 3).
    pub sync_window: i64,
}

impl Default for CheckOptions {
    fn default() -> Self {
        Self {
            node: None,
            start: TimeSpec::default(),
            end: TimeSpec::default(),
            analysis_width: 256,
            blank_std: 0.004,
            frozen_change: 0.0005,
            frozen_frames: 12,
            cut_change: 0.15,
            cut_tolerance: 2,
            boredom_change: 0.002,
            boredom_seconds: 4.0,
            flash_delta: 0.1,
            flash_area: 0.25,
            flash_max_per_second: 3,
            min_contrast: 4.5,
            min_contrast_large: 3.0,
            large_text_px: 24.0,
            overlap_share: 0.1,
            sync_window: 3,
        }
    }
}

/// One analyzed frame: linear RGB over black and relative luminance.
pub struct FrameSample {
    pub frame: i64,
    pub width: u32,
    pub height: u32,
    pub rgb: Vec<[f32; 3]>,
    pub lum: Vec<f32>,
}

impl FrameSample {
    pub fn lum_at(&self, x: u32, y: u32) -> f32 {
        self.lum[(y.min(self.height - 1) * self.width + x.min(self.width - 1)) as usize]
    }
}

/// What every section sees.
pub struct Ctx {
    pub project: Arc<Project>,
    pub dir: Option<PathBuf>,
    pub node: String,
    pub opts: CheckOptions,
    pub start: i64,
    pub end: i64,
    /// Analysis scale (analysis pixels per project pixel).
    pub scale: f32,
    /// Every frame in `start..=end`, in order.
    pub frames: Vec<FrameSample>,
    /// The checked node and everything feeding it.
    pub upstream: BTreeSet<String>,
}

impl Ctx {
    pub fn seconds(&self, frame: i64) -> f64 {
        self.project.settings.seconds(frame as f64)
    }

    pub fn sample(&self, frame: i64) -> Option<&FrameSample> {
        self.frames.get((frame - self.start) as usize)
    }

    /// Upstream nodes (in a stable order).
    pub fn nodes(&self) -> impl Iterator<Item = &Node> {
        self.project.nodes.values().filter(|n| self.upstream.contains(&n.id))
    }

    pub fn issue(&self, frame: i64, end: Option<i64>, element: impl Into<String>, kind: &str, severity: Severity, message: String, fix: String) -> Issue {
        Issue {
            time_s: (self.seconds(frame) * 1000.0).round() / 1000.0,
            frame,
            end_frame: end.filter(|e| *e != frame),
            element: element.into(),
            kind: kind.into(),
            severity,
            message,
            fix,
        }
    }
}

pub fn element(n: &Node) -> String {
    format!("{} ({})", n.name, n.id)
}

/// `node` and every node it reads from.
pub fn upstream_of(project: &Project, node: &str) -> BTreeSet<String> {
    let mut seen = BTreeSet::new();
    let mut stack = vec![node.to_string()];
    while let Some(id) = stack.pop() {
        if !seen.insert(id.clone()) {
            continue;
        }
        if let Some(n) = project.nodes.get(&id) {
            stack.extend(n.inputs.values().map(|l| l.node.clone()));
        }
    }
    seen
}

pub fn relative_luminance(rgb: [f32; 3]) -> f32 {
    0.2126 * rgb[0] + 0.7152 * rgb[1] + 0.0722 * rgb[2]
}

/// Renders the range and runs every section.
pub fn run(render: &RenderFn, project: Arc<Project>, dir: Option<PathBuf>, node: &str, opts: CheckOptions) -> Result<CheckReport> {
    let last = project.settings.duration as i64 - 1;
    let start = opts.start.resolve(&project, 0).map_err(|e| anyhow!("start: {e}"))?;
    let end = opts.end.resolve(&project, last).map_err(|e| anyhow!("end: {e}"))?;
    if end < start {
        bail!("end (frame {end}) is before start (frame {start})");
    }
    if end - start > 20_000 {
        bail!("{} frames is too many to check at once; check a shorter range", end - start + 1);
    }
    let scale = (opts.analysis_width.clamp(32, 1024) as f32 / project.settings.width as f32).min(1.0);
    let mut frames = Vec::with_capacity((end - start + 1) as usize);
    for frame in start..=end {
        let px = render(RenderJob {
            project: project.clone(),
            dir: dir.clone(),
            node: node.to_string(),
            frame,
            scale,
            encoding: FrameEncoding::LinearPremultiplied,
            motion_blur: false,
        })?;
        let rgb: Vec<[f32; 3]> = px.data.chunks_exact(4).map(|p| [p[0].max(0.0), p[1].max(0.0), p[2].max(0.0)]).collect();
        let lum = rgb.iter().map(|c| relative_luminance(*c).min(1.0)).collect();
        frames.push(FrameSample { frame, width: px.width, height: px.height, rgb, lum });
    }
    let ctx = Ctx { upstream: upstream_of(&project, node), project, dir, node: node.to_string(), opts, start, end, scale, frames };
    let mut report = CheckReport { node: node.to_string(), start_frame: start, end_frame: end, frames_checked: ctx.frames.len(), ..Default::default() };
    picture::check(&ctx, &mut report)?;
    text::check(&ctx, &mut report)?;
    style::check(&ctx, &mut report)?;
    sync::check(&ctx, &mut report)?;
    audio::check(&ctx, &mut report)?;
    color::check(&ctx, &mut report)?;
    sources::check(&ctx, &mut report)?;
    report.issues.sort_by(|a, b| b.severity.cmp(&a.severity).then(a.frame.cmp(&b.frame)).then(a.kind.cmp(&b.kind)));
    Ok(report)
}

/// Groups sorted frames into inclusive runs of consecutive frames.
pub fn runs(frames: &[i64]) -> Vec<(i64, i64)> {
    let mut out: Vec<(i64, i64)> = Vec::new();
    for &f in frames {
        match out.last_mut() {
            Some((_, e)) if *e + 1 == f => *e = f,
            _ => out.push((f, f)),
        }
    }
    out
}
