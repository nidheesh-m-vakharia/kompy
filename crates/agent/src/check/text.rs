//! Text checks: cropped by the frame, overlapping other text, and contrast
//! against the pixels behind it (WCAG contrast ratio).
//!
//! Bounds come from laying the text out exactly as the text node does
//! (same shaping and rasterizer), at the node's position. They assume the
//! text is not moved by a transform further downstream.

use std::collections::{BTreeMap, HashMap};

use anyhow::Result;
use kompy_core::{Node, Value};
use kompy_render::sources::TextSystem;
use serde_json::json;

use super::{CheckReport, Ctx, Severity, element};

/// No crop: measure the whole text, wherever it falls relative to the frame.
const UNBOUNDED_VIEW: [f32; 4] = [-1.0e7, -1.0e7, 2.0e7, 2.0e7];

/// A laid-out text: coverage, the raster pixel at the node's position, and
/// the tight box of inked pixels in raster coordinates.
struct Layout {
    cov: kompy_media::Pixels,
    anchor: [f32; 2],
    ink: Option<[u32; 4]>,
}

fn layout(ts: &mut TextSystem, n: &Node, frame: f64) -> (Layout, f64) {
    let v = |name: &str| n.param_at(name, frame);
    let num = |name: &str, d: f64| v(name).and_then(|x| x.as_f64()).unwrap_or(d);
    let text = v("text").and_then(|x| x.as_str().map(String::from)).unwrap_or_default();
    let font = v("font").and_then(|x| x.as_str().map(String::from)).unwrap_or_default();
    let size = num("font_size", 120.0);
    let align = match v("align").as_ref().and_then(Value::as_str) {
        Some("center") => 1,
        Some("right") => 2,
        _ => 0,
    };
    let pick = |name: &str, options: &[&str], d: usize| v(name).as_ref().and_then(Value::as_str).and_then(|s| options.iter().position(|o| *o == s)).unwrap_or(d);
    let face = kompy_render::sources::Face {
        family: &font,
        weight: (pick("weight", &kompy_render::sources::WEIGHTS, 3) as u16 + 1) * 100,
        italic: pick("style", &["normal", "italic"], 0) == 1,
        stretch: pick("stretch", &kompy_render::sources::STRETCHES, 4) as u16 + 1,
    };
    let r = ts.rasterize(&text, face, size as f32, align, num("tracking", 0.0) as f32, num("line_height", 1.2) as f32, UNBOUNDED_VIEW);
    let (mut x0, mut y0, mut x1, mut y1) = (u32::MAX, u32::MAX, 0, 0);
    for y in 0..r.pixels.height {
        for x in 0..r.pixels.width {
            if r.pixels.pixel(x, y)[3] > 0.05 {
                x0 = x0.min(x);
                y0 = y0.min(y);
                x1 = x1.max(x + 1);
                y1 = y1.max(y + 1);
            }
        }
    }
    let ink = (x0 < x1).then_some([x0, y0, x1, y1]);
    (Layout { cov: r.pixels, anchor: r.anchor, ink }, size)
}

/// Where the raster's (0, 0) lands in project pixels (top-left origin).
fn origin(ctx: &Ctx, n: &Node, frame: f64, anchor: [f32; 2]) -> [f64; 2] {
    let pos = n.param_at("position", frame).and_then(|v| v.as_vec2()).unwrap_or([0.0, 0.0]);
    let st = &ctx.project.settings;
    [st.width as f64 / 2.0 + pos[0] - anchor[0] as f64, st.height as f64 / 2.0 + pos[1] - anchor[1] as f64]
}

fn median(v: &mut [f32]) -> f32 {
    v.sort_by(f32::total_cmp);
    v[v.len() / 2]
}

/// Below this measured contrast the text is treated as not visible.
const HIDDEN_RATIO: f32 = 1.1;

pub fn contrast_ratio(a: f32, b: f32) -> f32 {
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// A param's value at `frame` with its expression run (when the engine is
/// available), else its static or keyed value, else `default`.
fn resolved(ctx: &Ctx, engine: Option<&kompy_script::ScriptEngine>, n: &Node, param: &str, frame: f64, default: f64) -> f64 {
    let p = n.params.get(param);
    let v = match (p, engine) {
        (Some(p), Some(e)) if p.expression().is_some() => e.resolve(&ctx.project, &n.id, param, frame).ok(),
        (Some(p), _) => Some(p.value_at(frame)),
        (None, _) => None,
    };
    v.and_then(|v| v.as_f64()).unwrap_or(default)
}

/// How opaque node `id` is in the checked output at `frame`: the merges it
/// is the foreground of and the strips it passes through multiply in their
/// opacity (and fades); the most opaque path wins.
fn shown_opacity(ctx: &Ctx, engine: Option<&kompy_script::ScriptEngine>, id: &str, frame: f64, depth: usize) -> f64 {
    if id == ctx.node || depth > 64 {
        return 1.0;
    }
    let f = frame.round() as i64;
    let mut best: Option<f64> = None;
    for (down, port) in ctx.project.downstream_links(id) {
        if !ctx.upstream.contains(&down) {
            continue;
        }
        let n = &ctx.project.nodes[&down];
        let here = match (n.kind.as_str(), port.as_str()) {
            (_, "mask") => continue,
            ("merge", "foreground") if n.bypass => 1.0,
            ("merge", "foreground") if !n.visible_at(f) => 0.0,
            ("merge", "foreground") => resolved(ctx, engine, n, "opacity", frame, 1.0) * resolved(ctx, engine, n, "mix", frame, 1.0),
            ("strip", _) if !n.visible_at(f) => 0.0,
            ("strip", _) if n.bypass => 1.0,
            ("strip", _) => {
                let values: BTreeMap<String, Value> =
                    [("opacity", 1.0), ("fade_in", 0.0), ("fade_out", 0.0)].map(|(k, d)| (k.to_string(), Value::Number(resolved(ctx, engine, n, k, frame, d)))).into();
                kompy_render::strip_opacity(n, &values, f, ctx.project.settings.frame_rate.as_f64())
            }
            _ => 1.0,
        };
        let o = here.clamp(0.0, 1.0) * shown_opacity(ctx, engine, &down, frame, depth + 1);
        best = Some(best.map_or(o, |b: f64| b.max(o)));
    }
    best.unwrap_or(1.0)
}

pub fn check(ctx: &Ctx, report: &mut CheckReport) -> Result<()> {
    let texts: Vec<&Node> = ctx.nodes().filter(|n| n.kind == "text").collect();
    if texts.is_empty() {
        return Ok(());
    }
    let o = &ctx.opts;
    let st = &ctx.project.settings;
    let (w, h) = (st.width as f64, st.height as f64);
    // Sample about twice a second, plus every keyframe of a text node.
    let every = (st.frame_rate.as_f64() / 2.0).round().max(1.0) as i64;
    let mut sample_frames: Vec<i64> = (ctx.start..=ctx.end).step_by(every as usize).collect();
    for n in &texts {
        for p in n.params.values() {
            sample_frames.extend(p.keys().iter().map(|k| k.frame).filter(|f| (ctx.start..=ctx.end).contains(f)));
        }
    }
    sample_frames.sort();
    sample_frames.dedup();

    let mut ts = TextSystem::new();
    let engine = kompy_script::ScriptEngine::new().ok();
    let mut cache: HashMap<(String, String), (Layout, f64)> = HashMap::new();
    let mut cropped: BTreeMap<String, Vec<i64>> = BTreeMap::new();
    let mut overlaps: BTreeMap<(String, String), Vec<i64>> = BTreeMap::new();
    let mut worst_contrast: BTreeMap<String, (f32, i64, f32)> = BTreeMap::new();

    for &frame in &sample_frames {
        let t = frame as f64;
        let mut boxes: Vec<(&Node, [f64; 4])> = Vec::new();
        for n in texts.iter().filter(|n| n.visible_at(frame) && !n.bypass) {
            // Layout depends only on text params; key the cache by them.
            let key = (n.id.clone(), ["text", "font", "font_size", "align", "tracking", "line_height"].iter().map(|p| format!("{:?}", n.param_at(p, t))).collect::<String>());
            let (lay, size) = cache.entry(key).or_insert_with(|| layout(&mut ts, n, t));
            let Some(ink) = lay.ink else { continue };
            let org = origin(ctx, n, t, lay.anchor);
            let bx = [org[0] + ink[0] as f64, org[1] + ink[1] as f64, org[0] + ink[2] as f64, org[1] + ink[3] as f64];
            if bx[0] < -0.5 || bx[1] < -0.5 || bx[2] > w + 0.5 || bx[3] > h + 0.5 {
                cropped.entry(n.id.clone()).or_default().push(frame);
            }
            boxes.push((n, bx));

            // Contrast: inked vs uninked analysis pixels inside the box.
            // Text partly faded (or fading) on its way to the output is
            // mid-transition, not unreadable: measure it only when fully shown.
            let shown = shown_opacity(ctx, engine.as_ref(), &n.id, t, 0);
            let settled = (shown_opacity(ctx, engine.as_ref(), &n.id, t + 1.0, 0) - shown).abs() < 0.02;
            if shown < 0.9 || !settled {
                continue;
            }
            if let Some(s) = ctx.sample(frame) {
                let (mut ink_l, mut bg_l) = (Vec::new(), Vec::new());
                let sc = ctx.scale as f64;
                let (ax0, ay0) = ((bx[0].max(0.0) * sc) as u32, (bx[1].max(0.0) * sc) as u32);
                let (ax1, ay1) = (((bx[2].min(w) * sc).ceil() as u32).min(s.width), ((bx[3].min(h) * sc).ceil() as u32).min(s.height));
                for ay in ay0..ay1 {
                    for ax in ax0..ax1 {
                        let rx = ((ax as f64 + 0.5) / sc - org[0]).floor();
                        let ry = ((ay as f64 + 0.5) / sc - org[1]).floor();
                        if rx < 0.0 || ry < 0.0 || rx >= lay.cov.width as f64 || ry >= lay.cov.height as f64 {
                            continue;
                        }
                        // Coverage over the analysis pixel's footprint.
                        let rad = (0.5 / sc).ceil() as i64;
                        let (mut cmax, mut cmin): (f32, f32) = (0.0, 1.0);
                        for dy in -rad..=rad {
                            for dx in -rad..=rad {
                                let (x, y) = (rx as i64 + dx, ry as i64 + dy);
                                let c = if x >= 0 && y >= 0 && (x as u32) < lay.cov.width && (y as u32) < lay.cov.height {
                                    lay.cov.pixel(x as u32, y as u32)[3]
                                } else {
                                    0.0
                                };
                                cmax = cmax.max(c);
                                cmin = cmin.min(c);
                            }
                        }
                        // Background: no glyph anywhere in the pixel's
                        // footprint. Ink: glyph over the whole footprint
                        // (thin strokes at analysis size mix with the
                        // background, so they are not used).
                        let l = s.lum_at(ax, ay);
                        if cmax < 0.02 {
                            bg_l.push(l);
                        } else if cmin > 0.95 {
                            ink_l.push(l);
                        }
                    }
                }
                if bg_l.len() >= 8 {
                    let c = n.param_at("color", t).and_then(|v| v.as_vec4()).unwrap_or([1.0; 4]);
                    let color_l = super::relative_luminance([c[0] as f32, c[1] as f32, c[2] as f32]);
                    let bg = median(&mut bg_l);
                    let text_l = if ink_l.len() >= 4 { median(&mut ink_l) } else { color_l };
                    // Ink indistinguishable from the background although the
                    // text's own color would stand out: the text is not shown
                    // at this frame (masked, faded out or covered), which is
                    // not a readability problem.
                    if contrast_ratio(text_l, bg) < HIDDEN_RATIO && contrast_ratio(color_l, bg) >= HIDDEN_RATIO * 2.0 {
                        continue;
                    }
                    let ratio = contrast_ratio(text_l, bg);
                    let e = worst_contrast.entry(n.id.clone()).or_insert((f32::MAX, frame, *size as f32));
                    if ratio < e.0 {
                        *e = (ratio, frame, *size as f32);
                    }
                }
            }
        }
        for i in 0..boxes.len() {
            for j in i + 1..boxes.len() {
                let (a, b) = (boxes[i].1, boxes[j].1);
                let iw = (a[2].min(b[2]) - a[0].max(b[0])).max(0.0);
                let ih = (a[3].min(b[3]) - a[1].max(b[1])).max(0.0);
                let smaller = ((a[2] - a[0]) * (a[3] - a[1])).min((b[2] - b[0]) * (b[3] - b[1])).max(1.0);
                if iw * ih / smaller > o.overlap_share {
                    overlaps.entry((boxes[i].0.id.clone(), boxes[j].0.id.clone())).or_default().push(frame);
                }
            }
        }
    }

    let node = |id: &str| ctx.project.nodes.get(id).expect("upstream node");
    for (id, frames) in &cropped {
        let n = node(id);
        let (a, b) = (frames[0], *frames.last().unwrap());
        report.issues.push(ctx.issue(
            a,
            Some(b),
            element(n),
            "text_cropped",
            Severity::Warning,
            format!("text {:?} runs past the edge of the frame", n.param_at("text", a as f64).and_then(|v| v.as_str().map(String::from)).unwrap_or_default()),
            "move it inward, reduce font_size, or break the line; if it is meant to enter or leave the frame, ignore this".into(),
        ));
    }
    for ((ia, ib), frames) in &overlaps {
        let (na, nb) = (node(ia), node(ib));
        report.issues.push(ctx.issue(
            frames[0],
            Some(*frames.last().unwrap()),
            format!("{} / {}", element(na), element(nb)),
            "text_overlap",
            Severity::Warning,
            format!("text {} and {} overlap", na.name, nb.name),
            "move one of them, or time them so they are not on screen together".into(),
        ));
    }
    let mut contrast = Vec::new();
    for (id, (ratio, frame, size)) in &worst_contrast {
        let n = node(id);
        let min = if *size as f64 >= o.large_text_px { o.min_contrast_large } else { o.min_contrast } as f32;
        contrast.push(json!({ "element": element(n), "worst_ratio": (ratio * 100.0).round() / 100.0, "frame": frame, "required": min }));
        if *ratio < min {
            report.issues.push(ctx.issue(
                *frame,
                None,
                element(n),
                "low_contrast",
                Severity::Warning,
                format!("text contrast {ratio:.2}:1 against what is behind it; at least {min}:1 is needed to be readable"),
                "make the text lighter or darker, add a backing shape or a drop shadow, or darken/blur the background behind it".into(),
            ));
        }
    }
    report.sections.insert("text".into(), json!({ "frames_sampled": sample_frames.len(), "contrast": contrast }));
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn wcag_contrast_ratio() {
        assert!((super::contrast_ratio(1.0, 0.0) - 21.0).abs() < 1e-5);
        assert!((super::contrast_ratio(0.5, 0.5) - 1.0).abs() < 1e-6);
    }
}
