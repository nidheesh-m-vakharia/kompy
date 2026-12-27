//! Looking at a film without watching it: time specs (frames, seconds,
//! bars and beats, markers), region crops at full resolution, and contact
//! sheets with every cell labeled with its time.

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Result, anyhow, bail};
use kompy_core::Project;
use kompy_media::Pixels;
use kompy_media::encode::FrameEncoding;
use schemars::JsonSchema;
use serde::Deserialize;

use crate::{RenderFn, RenderJob};

/// A point in time, given one way: a frame, seconds, bars and beats, or a
/// marker name. Also accepted as a bare frame number or a shorthand string:
/// `42` (frame), `"1.5s"` (seconds), `"3:2"` (bar:beat), `"@doc_lands"`.
#[derive(Clone, Debug, Default, Deserialize, JsonSchema)]
#[serde(try_from = "TimeSpecInput")]
pub struct TimeSpec {
    #[serde(default)]
    pub frame: Option<i64>,
    /// Seconds from the start.
    #[serde(default)]
    pub time: Option<f64>,
    /// "bar:beat", 1-based, beat may be fractional ("3:2.5"), at the project tempo.
    #[serde(default)]
    pub bars_beats: Option<String>,
    /// A marker name, e.g. "doc_lands".
    #[serde(default)]
    pub marker: Option<String>,
}

/// The accepted JSON forms of a [`TimeSpec`].
#[derive(Deserialize, JsonSchema)]
#[serde(untagged)]
enum TimeSpecInput {
    /// A frame number.
    Frame(i64),
    /// Shorthand: "1.5s" (seconds), "3:2" (bar:beat) or "@marker".
    Short(String),
    /// Exactly one of the fields.
    Full {
        #[serde(default)]
        frame: Option<i64>,
        #[serde(default)]
        time: Option<f64>,
        #[serde(default)]
        bars_beats: Option<String>,
        #[serde(default)]
        marker: Option<String>,
    },
}

impl TryFrom<TimeSpecInput> for TimeSpec {
    type Error = String;

    fn try_from(v: TimeSpecInput) -> Result<Self, String> {
        Ok(match v {
            TimeSpecInput::Frame(f) => TimeSpec { frame: Some(f), ..Default::default() },
            TimeSpecInput::Short(s) => TimeSpec::parse(&s)?,
            TimeSpecInput::Full { frame, time, bars_beats, marker } => TimeSpec { frame, time, bars_beats, marker },
        })
    }
}

impl TimeSpec {
    /// Parses the shorthand: `42`, `1.5s`, `3:2` or `@marker`.
    pub fn parse(s: &str) -> Result<TimeSpec, String> {
        let s = s.trim();
        let bad = || format!("{s:?} is not a time; use 42 (frame), 1.5s (seconds), 3:2 (bar:beat) or @marker");
        let mut t = TimeSpec::default();
        if let Some(m) = s.strip_prefix('@') {
            t.marker = Some(m.to_string());
        } else if s.contains(':') {
            t.bars_beats = Some(s.to_string());
        } else if let Some(secs) = s.strip_suffix('s') {
            t.time = Some(secs.trim().parse().map_err(|_| bad())?);
        } else {
            t.frame = Some(s.parse().map_err(|_| bad())?);
        }
        Ok(t)
    }

    pub fn is_empty(&self) -> bool {
        self.frame.is_none() && self.time.is_none() && self.bars_beats.is_none() && self.marker.is_none()
    }

    /// The frame this spec names, or `default` when it names nothing.
    pub fn resolve(&self, project: &Project, default: i64) -> Result<i64, String> {
        let given = [self.frame.is_some(), self.time.is_some(), self.bars_beats.is_some(), self.marker.is_some()];
        if given.iter().filter(|g| **g).count() > 1 {
            return Err("give the time one way: frame, time (seconds), bars_beats (\"bar:beat\") or marker".into());
        }
        let st = &project.settings;
        let frame = if let Some(f) = self.frame {
            f
        } else if let Some(t) = self.time {
            st.frame_at_seconds(t).round() as i64
        } else if let Some(bb) = &self.bars_beats {
            let (bar, beat) = parse_bars_beats(bb)?;
            st.frame_at_bar_beat(bar, beat).round() as i64
        } else if let Some(m) = &self.marker {
            project.marker_frame(m).ok_or_else(|| {
                let names: Vec<_> = project.markers.keys().cloned().collect();
                format!("no marker named {m:?}; markers: {}", if names.is_empty() { "(none)".into() } else { names.join(", ") })
            })?
        } else {
            default
        };
        let last = st.duration as i64 - 1;
        if frame < 0 || frame > last {
            return Err(format!("frame {frame} is outside the project (0..={last}, {:.2} s)", st.seconds(last as f64)));
        }
        Ok(frame)
    }
}

/// Parses "bar:beat" (1-based; beat may be fractional).
pub fn parse_bars_beats(s: &str) -> Result<(i64, f64), String> {
    let bad = || format!("bars_beats {s:?} is invalid; use \"bar:beat\", 1-based, e.g. \"2:1\" or \"3:2.5\"");
    let (bar, beat) = s.split_once(':').ok_or_else(bad)?;
    let bar: i64 = bar.trim().parse().map_err(|_| bad())?;
    let beat: f64 = beat.trim().parse().map_err(|_| bad())?;
    if bar < 1 || beat < 1.0 {
        return Err(bad());
    }
    Ok((bar, beat))
}

/// MM:SS:FF timecode for a frame.
pub fn timecode(project: &Project, frame: i64) -> String {
    let fps = project.settings.frame_rate.as_f64();
    let secs = (frame as f64 / fps).floor() as i64;
    let ff = frame - (secs as f64 * fps).round() as i64;
    format!("{:02}:{:02}:{:02}", secs / 60, secs % 60, ff.max(0))
}

/// A rectangle in project pixels, top-left origin.
#[derive(Clone, Copy, Debug, Deserialize, JsonSchema)]
pub struct Region {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

/// Crops `px` (a render of the whole frame at `scale`) to `region`.
pub fn crop(px: &Pixels, project: &Project, region: Region, scale: f32) -> Result<Pixels, String> {
    let (pw, ph) = (project.settings.width as f64, project.settings.height as f64);
    if region.w <= 0.0 || region.h <= 0.0 || region.x < 0.0 || region.y < 0.0 || region.x + region.w > pw || region.y + region.h > ph {
        return Err(format!(
            "region {}x{} at ({}, {}) is not inside the {}x{} frame; x, y, w, h are project pixels from the top-left",
            region.w, region.h, region.x, region.y, pw, ph
        ));
    }
    let s = scale as f64;
    let x0 = ((region.x * s).floor() as u32).min(px.width - 1);
    let y0 = ((region.y * s).floor() as u32).min(px.height - 1);
    let w = ((region.w * s).ceil() as u32).clamp(1, px.width - x0);
    let h = ((region.h * s).ceil() as u32).clamp(1, px.height - y0);
    let mut out = Pixels::new(w, h);
    for y in 0..h {
        let src = (((y0 + y) * px.width + x0) * 4) as usize;
        let dst = (y * w * 4) as usize;
        out.data[dst..dst + (w * 4) as usize].copy_from_slice(&px.data[src..src + (w * 4) as usize]);
    }
    Ok(out)
}

/// What a contact sheet covers.
#[derive(Clone, Debug, Default, Deserialize, JsonSchema)]
pub struct SheetArg {
    /// Node to render; defaults to the viewer's input.
    #[serde(default)]
    pub node: Option<String>,
    /// First frame (default 0).
    #[serde(default)]
    pub start: TimeSpec,
    /// Last frame, inclusive (default the last frame).
    #[serde(default)]
    pub end: TimeSpec,
    /// Frames between cells; default spreads about 24 cells over the range.
    #[serde(default)]
    pub step: Option<i64>,
    /// Cells per row (default 6).
    #[serde(default)]
    pub columns: Option<u32>,
    /// Width of each thumbnail in pixels (default 256).
    #[serde(default)]
    pub thumb_width: Option<u32>,
}

pub struct Sheet {
    pub image: image::RgbaImage,
    pub frames: Vec<i64>,
}

/// Renders thumbnails over a range and lays them out with time labels.
pub fn contact_sheet(render: &RenderFn, project: Arc<Project>, dir: Option<PathBuf>, node: &str, a: &SheetArg) -> Result<Sheet> {
    let start = a.start.resolve(&project, 0).map_err(|e| anyhow!("start: {e}"))?;
    let last = project.settings.duration as i64 - 1;
    let end = a.end.resolve(&project, last).map_err(|e| anyhow!("end: {e}"))?;
    if end < start {
        bail!("end (frame {end}) is before start (frame {start})");
    }
    let step = a.step.unwrap_or(((end - start) / 23).max(1));
    if step < 1 {
        bail!("step must be at least 1 frame");
    }
    let frames: Vec<i64> = (start..=end).step_by(step as usize).collect();
    if frames.len() > 400 {
        bail!("{} cells is too many; use a larger step (at most 400 cells)", frames.len());
    }
    let cols = a.columns.unwrap_or(6).clamp(1, 32);
    let tw = a.thumb_width.unwrap_or(256).clamp(32, 1024);
    let scale = (tw as f32 / project.settings.width as f32).min(1.0);
    let th = ((project.settings.height as f32 * scale).round() as u32).max(1);
    let label_h = 22u32;
    let gap = 6u32;
    let rows = (frames.len() as u32).div_ceil(cols);
    let (sw, sh) = (cols * (tw + gap) + gap, rows * (th + label_h + gap) + gap);
    let mut sheet = image::RgbaImage::from_pixel(sw, sh, image::Rgba([17, 17, 17, 255]));
    let mut text = kompy_render::sources::TextSystem::new();
    for (i, frame) in frames.iter().enumerate() {
        let (cx, cy) = ((i as u32 % cols) * (tw + gap) + gap, (i as u32 / cols) * (th + label_h + gap) + gap);
        let job = RenderJob {
            project: project.clone(),
            dir: dir.clone(),
            node: node.to_string(),
            frame: *frame,
            scale,
            encoding: FrameEncoding::SrgbStraight,
            motion_blur: false,
        };
        let thumb = render(job)?.to_rgba8();
        for (x, y, p) in thumb.enumerate_pixels() {
            if x < tw && y < th {
                // Over the sheet's dark background (straight alpha).
                let a = p[3] as u32;
                let bg = sheet.get_pixel(cx + x, cy + y).0;
                let mix = |c: u8, b: u8| ((c as u32 * a + b as u32 * (255 - a)) / 255) as u8;
                sheet.put_pixel(cx + x, cy + y, image::Rgba([mix(p[0], bg[0]), mix(p[1], bg[1]), mix(p[2], bg[2]), 255]));
            }
        }
        let label = format!("{}  f{}", timecode(&project, *frame), frame);
        let raster = text.rasterize(&label, kompy_render::sources::Face::regular("monospace"), 14.0, 0, 0.0, 1.2, [-1.0e7, -1.0e7, 2.0e7, 2.0e7]);
        let (lx, ly) = (cx + 2, cy + th + 3);
        for y in 0..raster.pixels.height {
            for x in 0..raster.pixels.width {
                let (px, py) = (lx + x, ly + y);
                if px >= sw || py >= sh || x >= tw {
                    continue;
                }
                let cov = raster.pixels.pixel(x, y)[3];
                if cov > 0.0 {
                    let bg = sheet.get_pixel(px, py).0;
                    let v = |b: u8| (b as f32 * (1.0 - cov) + 238.0 * cov) as u8;
                    sheet.put_pixel(px, py, image::Rgba([v(bg[0]), v(bg[1]), v(bg[2]), 255]));
                }
            }
        }
    }
    Ok(Sheet { image: sheet, frames })
}

#[cfg(test)]
mod tests {
    use super::*;
    use kompy_core::{Rational, Settings, Tempo};

    fn project() -> Project {
        let mut p = Project::default();
        p.settings = Settings { frame_rate: Rational::new(60, 1), duration: 600, tempo: Tempo { bpm: 96.0, beats_per_bar: 4, offset: 0 }, ..Default::default() };
        p.markers.insert("doc_lands".into(), kompy_core::Marker { frame: 120, note: String::new() });
        p
    }

    #[test]
    fn time_specs_resolve_to_frames() {
        let p = project();
        let spec = |f: fn(&mut TimeSpec)| {
            let mut s = TimeSpec::default();
            f(&mut s);
            s
        };
        assert_eq!(spec(|s| s.time = Some(1.5)).resolve(&p, 0), Ok(90));
        assert_eq!(spec(|s| s.bars_beats = Some("2:1".into())).resolve(&p, 0), Ok(150));
        assert_eq!(spec(|s| s.marker = Some("doc_lands".into())).resolve(&p, 0), Ok(120));
        assert_eq!(TimeSpec::default().resolve(&p, 7), Ok(7));
        assert!(spec(|s| s.marker = Some("x".into())).resolve(&p, 0).unwrap_err().contains("doc_lands"));
        assert!(spec(|s| s.frame = Some(900)).resolve(&p, 0).unwrap_err().contains("outside"));
        assert!(spec(|s| s.bars_beats = Some("2.1".into())).resolve(&p, 0).unwrap_err().contains("bar:beat"));
        let both = TimeSpec { frame: Some(1), time: Some(1.0), ..Default::default() };
        assert!(both.resolve(&p, 0).is_err());
        assert_eq!(timecode(&p, 125), "00:02:05");
    }

    #[test]
    fn crop_takes_the_region_at_scale() {
        let mut p = Project::default();
        p.settings.width = 100;
        p.settings.height = 50;
        let mut px = Pixels::new(200, 100);
        px.data[((20 * 200 + 40) * 4) as usize] = 1.0;
        let c = crop(&px, &p, Region { x: 20.0, y: 10.0, w: 10.0, h: 10.0 }, 2.0).unwrap();
        assert_eq!((c.width, c.height), (20, 20));
        assert_eq!(c.pixel(0, 0)[0], 1.0);
        assert!(crop(&px, &p, Region { x: 95.0, y: 0.0, w: 10.0, h: 10.0 }, 2.0).is_err());
    }
}

#[cfg(test)]
mod time_spec_tests {
    use super::TimeSpec;

    #[test]
    fn accepts_numbers_shorthand_and_objects() {
        let f: TimeSpec = serde_json::from_str("12").unwrap();
        assert_eq!(f.frame, Some(12));
        let s: TimeSpec = serde_json::from_str("\"1.5s\"").unwrap();
        assert_eq!(s.time, Some(1.5));
        let b: TimeSpec = serde_json::from_str("\"3:2\"").unwrap();
        assert_eq!(b.bars_beats.as_deref(), Some("3:2"));
        let m: TimeSpec = serde_json::from_str("\"@doc_lands\"").unwrap();
        assert_eq!(m.marker.as_deref(), Some("doc_lands"));
        let o: TimeSpec = serde_json::from_str("{\"time\": 2.0}").unwrap();
        assert_eq!(o.time, Some(2.0));
        let e = serde_json::from_str::<TimeSpec>("\"soon\"").unwrap_err().to_string();
        assert!(e.contains("1.5s"), "{e}");
    }
}
