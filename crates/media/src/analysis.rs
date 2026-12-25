//! Reference matching: shot boundaries, pacing and color of a video, so an
//! agent can study a reference it cannot watch.
//!
//! Frames are decoded small (160 px wide) through ffmpeg. A cut is where the
//! color histogram distance between consecutive frames jumps (the classic
//! histogram-difference shot detector). Scale changes are estimated from
//! how much fine detail (mean gradient) a shot gains or loses: pushing in
//! enlarges features, so detail density falls; pulling out raises it.

use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};

use anyhow::{Context, Result, bail};
use serde::Serialize;

use crate::video::{ffmpeg_bin, probe};

const WIDTH: u32 = 160;

#[derive(Clone, Debug, Serialize)]
pub struct Swatch {
    /// sRGB hex, e.g. "#1d4ed8".
    pub hex: String,
    /// Share of the shot's pixels near this color (0..1).
    pub share: f64,
}

#[derive(Clone, Debug, Serialize)]
pub struct Shot {
    pub start_s: f64,
    pub end_s: f64,
    pub length_s: f64,
    pub start_frame: u64,
    pub frames: u64,
    pub palette: Vec<Swatch>,
    /// Mean luma, 0..1 (display-encoded).
    pub brightness: f64,
    /// Mean HSV saturation, 0..1.
    pub saturation: f64,
    /// Detail density at the end of the shot over the start: below 1 is a
    /// push in (features grow), above 1 a pull out. 1 is steady.
    pub detail_ratio: f64,
    /// "push_in", "pull_out" or "steady", from `detail_ratio`.
    pub scale_change: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct ReferenceAnalysis {
    pub duration_s: f64,
    pub fps: f64,
    pub width: u32,
    pub height: u32,
    pub shots: Vec<Shot>,
    pub cuts_s: Vec<f64>,
    pub average_shot_s: f64,
    pub median_shot_s: f64,
    /// Cuts in each 10-second window, in order: the pacing curve.
    pub cuts_per_10s: Vec<u32>,
    pub brightness: f64,
    pub saturation: f64,
    pub palette: Vec<Swatch>,
}

struct Frame {
    rgb: Vec<u8>,
    hist: Vec<f32>,
}

fn histogram(rgb: &[u8]) -> Vec<f32> {
    // 4x4x4 color bins, normalized.
    let mut h = vec![0f32; 64];
    for p in rgb.chunks_exact(3) {
        h[((p[0] >> 6) as usize) * 16 + ((p[1] >> 6) as usize) * 4 + (p[2] >> 6) as usize] += 1.0;
    }
    let n = (rgb.len() / 3).max(1) as f32;
    h.iter_mut().for_each(|v| *v /= n);
    h
}

/// Half the L1 distance between two normalized histograms (0 same, 1 disjoint).
fn hist_distance(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(x, y)| (x - y).abs()).sum::<f32>() / 2.0
}

fn detail(rgb: &[u8], w: usize, h: usize) -> f64 {
    let l = |x: usize, y: usize| {
        let i = (y * w + x) * 3;
        0.2126 * rgb[i] as f64 + 0.7152 * rgb[i + 1] as f64 + 0.0722 * rgb[i + 2] as f64
    };
    let mut sum = 0.0;
    for y in 0..h - 1 {
        for x in 0..w - 1 {
            sum += (l(x + 1, y) - l(x, y)).abs() + (l(x, y + 1) - l(x, y)).abs();
        }
    }
    sum / ((w - 1) * (h - 1)).max(1) as f64 / 255.0
}

fn palette(frames: &[&Frame], top: usize) -> Vec<Swatch> {
    // 3 bits per channel; average the colors that fall in each bin.
    let mut bins = vec![(0u64, [0u64; 3]); 512];
    let mut total = 0u64;
    for f in frames.iter().step_by((frames.len() / 12).max(1)) {
        for p in f.rgb.chunks_exact(3) {
            let i = ((p[0] >> 5) as usize) << 6 | ((p[1] >> 5) as usize) << 3 | (p[2] >> 5) as usize;
            bins[i].0 += 1;
            for c in 0..3 {
                bins[i].1[c] += p[c] as u64;
            }
            total += 1;
        }
    }
    let mut v: Vec<_> = bins.into_iter().filter(|b| b.0 > 0).collect();
    v.sort_by(|a, b| b.0.cmp(&a.0));
    v.into_iter()
        .take(top)
        .map(|(n, s)| Swatch {
            hex: format!("#{:02x}{:02x}{:02x}", s[0] / n, s[1] / n, s[2] / n),
            share: (n as f64 / total.max(1) as f64 * 1000.0).round() / 1000.0,
        })
        .collect()
}

fn brightness_saturation(frames: &[&Frame]) -> (f64, f64) {
    let (mut b, mut s, mut n) = (0.0f64, 0.0f64, 0.0f64);
    for f in frames.iter().step_by((frames.len() / 12).max(1)) {
        for p in f.rgb.chunks_exact(3) {
            let (r, g, bl) = (p[0] as f64 / 255.0, p[1] as f64 / 255.0, p[2] as f64 / 255.0);
            b += 0.2126 * r + 0.7152 * g + 0.0722 * bl;
            let (mx, mn) = (r.max(g).max(bl), r.min(g).min(bl));
            s += if mx > 0.0 { (mx - mn) / mx } else { 0.0 };
            n += 1.0;
        }
    }
    let r3 = |v: f64| (v * 1000.0).round() / 1000.0;
    (r3(b / n.max(1.0)), r3(s / n.max(1.0)))
}

/// Analyzes a reference video. `cut_threshold` is the histogram distance
/// (0..1) that counts as a cut (default 0.4).
pub fn analyze_reference(path: &Path, cut_threshold: f32) -> Result<ReferenceAnalysis> {
    let info = probe(path)?;
    if info.width == 0 || info.height == 0 {
        bail!("{} has no video stream", path.display());
    }
    let h = (((WIDTH as f64 * info.height as f64 / info.width as f64) / 2.0).round() as u32 * 2).max(2);
    let mut child = Command::new(ffmpeg_bin())
        .args(["-hide_banner", "-loglevel", "error", "-nostdin", "-i"])
        .arg(path)
        .args(["-map", "0:v:0", "-an", "-vf", &format!("scale={WIDTH}:{h},format=rgb24"), "-fps_mode", "passthrough", "-f", "rawvideo", "-"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .with_context(|| format!("running {} (is FFmpeg installed?)", ffmpeg_bin()))?;
    let mut out = child.stdout.take().unwrap();
    let size = (WIDTH * h * 3) as usize;
    let mut frames = Vec::new();
    loop {
        let mut buf = vec![0u8; size];
        if out.read_exact(&mut buf).is_err() {
            break;
        }
        let hist = histogram(&buf);
        frames.push(Frame { rgb: buf, hist });
    }
    let _ = child.wait();
    if frames.is_empty() {
        bail!("could not decode any frames from {}", path.display());
    }
    let fps = info.fps_f64();
    let mut starts = vec![0usize];
    for i in 1..frames.len() {
        // At least 3 frames between cuts, so flashes are not shots.
        if hist_distance(&frames[i - 1].hist, &frames[i].hist) > cut_threshold && i - starts.last().unwrap() >= 3 {
            starts.push(i);
        }
    }
    let secs = |f: usize| (f as f64 / fps * 1000.0).round() / 1000.0;
    let mut shots = Vec::new();
    for (k, &s) in starts.iter().enumerate() {
        let e = starts.get(k + 1).copied().unwrap_or(frames.len());
        let refs: Vec<&Frame> = frames[s..e].iter().collect();
        let (brightness, saturation) = brightness_saturation(&refs);
        let d0 = detail(&frames[s].rgb, WIDTH as usize, h as usize);
        let d1 = detail(&frames[e - 1].rgb, WIDTH as usize, h as usize);
        let ratio = if d0 > 1e-6 { ((d1 / d0) * 1000.0).round() / 1000.0 } else { 1.0 };
        shots.push(Shot {
            start_s: secs(s),
            end_s: secs(e),
            length_s: secs(e - s),
            start_frame: s as u64,
            frames: (e - s) as u64,
            palette: palette(&refs, 5),
            brightness,
            saturation,
            detail_ratio: ratio,
            scale_change: if ratio < 0.8 { "push_in" } else if ratio > 1.25 { "pull_out" } else { "steady" }.into(),
        });
    }
    let mut lengths: Vec<f64> = shots.iter().map(|s| s.length_s).collect();
    lengths.sort_by(f64::total_cmp);
    let duration = secs(frames.len());
    let cuts_s: Vec<f64> = starts[1..].iter().map(|f| secs(*f)).collect();
    let windows = (duration / 10.0).ceil().max(1.0) as usize;
    let mut cuts_per_10s = vec![0u32; windows];
    for c in &cuts_s {
        cuts_per_10s[((c / 10.0) as usize).min(windows - 1)] += 1;
    }
    let all: Vec<&Frame> = frames.iter().collect();
    let (brightness, saturation) = brightness_saturation(&all);
    Ok(ReferenceAnalysis {
        duration_s: duration,
        fps,
        width: info.width,
        height: info.height,
        average_shot_s: ((duration / shots.len() as f64) * 1000.0).round() / 1000.0,
        median_shot_s: lengths[lengths.len() / 2],
        shots,
        cuts_s,
        cuts_per_10s,
        brightness,
        saturation,
        palette: palette(&all, 6),
    })
}
