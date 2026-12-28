//! OpenTimelineIO (`.otio`, JSON) import and export, for exchanging cuts
//! with editing apps (Resolve, Premiere, Final Cut through their OTIO
//! adapters).
//!
//! Import turns a timeline into one stack: every clip becomes a strip of a
//! media node (one per file), higher video tracks in front; a dissolve
//! becomes a fade-in on the incoming strip over the outgoing one; a
//! `LinearTimeWarp` becomes the strip's speed; markers on the timeline,
//! tracks and clips become project markers; audio tracks become audio
//! clips. It is one batch of ordinary commands (one undo step).
//!
//! Export writes a stack back out: strips grouped into non-overlapping
//! video tracks (dissolves as transitions), project audio clips as audio
//! tracks, markers on the timeline. Anything either way cannot carry
//! (other effects and transitions, nested stacks, Kompy-only sources) is
//! listed in the report instead of being dropped silently.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde_json::{Value as J, json};

use crate::anim::Param;
use crate::audio::{AudioClip, AudioRole};
use crate::command::Command;
use crate::model::{Node, Project, TimeRange, new_id};
use crate::value::{Rational, Value};

/// The result of an import: the commands to apply, the stack they create
/// and what could not be carried over.
pub struct Imported {
    pub command: Command,
    pub stack: String,
    pub report: Vec<String>,
}

/// The result of an export: the OTIO document and what was left out.
pub struct Exported {
    pub doc: J,
    pub report: Vec<String>,
}

// ---- reading OTIO -----------------------------------------------------------

fn schema(v: &J) -> &str {
    v["OTIO_SCHEMA"].as_str().and_then(|s| s.split('.').next()).unwrap_or("")
}

/// A RationalTime in seconds.
fn seconds(v: &J) -> Option<f64> {
    let rate = v["rate"].as_f64().filter(|r| *r > 0.0)?;
    Some(v["value"].as_f64()? / rate)
}

/// A TimeRange as (start, duration) in seconds.
fn range(v: &J) -> Option<(f64, f64)> {
    Some((seconds(&v["start_time"])?, seconds(&v["duration"])?))
}

fn rate_of(v: &J) -> Option<f64> {
    v["source_range"]["duration"]["rate"].as_f64().filter(|r| *r > 0.0)
}

/// Video rates as exact rationals (23.976 is 24000/1001).
fn rational_of(rate: f64) -> Rational {
    for (num, den) in [(24000, 1001), (30000, 1001), (60000, 1001), (48000, 1001), (120000, 1001)] {
        if (rate - num as f64 / den as f64).abs() < 0.005 {
            return Rational::new(num, den);
        }
    }
    Rational::new(rate.round().max(1.0) as i64, 1)
}

/// A file URL or path, decoded, resolved against `base`.
fn url_to_path(url: &str, base: Option<&Path>) -> PathBuf {
    let raw = url.strip_prefix("file://localhost").or_else(|| url.strip_prefix("file://")).unwrap_or(url);
    let mut bytes = Vec::with_capacity(raw.len());
    let mut it = raw.bytes();
    while let Some(b) = it.next() {
        if b == b'%' {
            let hex: Vec<u8> = it.by_ref().take(2).collect();
            if let Some(v) = std::str::from_utf8(&hex).ok().and_then(|h| u8::from_str_radix(h, 16).ok()) {
                bytes.push(v);
                continue;
            }
            bytes.push(b'%');
            bytes.extend(hex);
        } else {
            bytes.push(b);
        }
    }
    let p = PathBuf::from(String::from_utf8_lossy(&bytes).into_owned());
    match base {
        Some(b) if p.is_relative() => b.join(p),
        _ => p,
    }
}

fn path_to_url(p: &Path) -> String {
    let s = p.to_string_lossy();
    let mut out = String::from("file://");
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'/' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// What a clip plays: a media node kind, its `file` param, and where the
/// media's own time starts (timecode), in seconds.
struct Media {
    kind: &'static str,
    file: PathBuf,
    start: f64,
}

fn media_of(clip: &J, base: Option<&Path>) -> Result<Media, String> {
    let r = if !clip["media_references"].is_null() {
        let key = clip["active_media_reference_key"].as_str().unwrap_or("DEFAULT_MEDIA");
        &clip["media_references"][key]
    } else {
        &clip["media_reference"]
    };
    let start = range(&r["available_range"]).map_or(0.0, |(s, _)| s);
    match schema(r) {
        "ExternalReference" => {
            let file = url_to_path(r["target_url"].as_str().ok_or("an external reference without a target_url")?, base);
            let ext = file.extension().and_then(|e| e.to_str()).unwrap_or_default().to_ascii_lowercase();
            let kind = if matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "tif" | "tiff" | "exr" | "webp" | "bmp") { "image" } else { "video" };
            Ok(Media { kind, file, start })
        }
        "ImageSequenceReference" => {
            let pad = r["frame_zero_padding"].as_u64().unwrap_or(4) as usize;
            let name = format!("{}{}{}", r["name_prefix"].as_str().unwrap_or(""), "#".repeat(pad.max(1)), r["name_suffix"].as_str().unwrap_or(""));
            let file = url_to_path(r["target_url_base"].as_str().unwrap_or(""), base).join(name);
            Ok(Media { kind: "image_sequence", file, start })
        }
        "MissingReference" | "" => Err("its media is missing (no file reference)".into()),
        other => Err(format!("its media reference type {other} is not supported")),
    }
}

/// Kompy marker names: letters, digits, '_' and '-'; unique.
fn marker_name(raw: &str, taken: &mut Vec<String>) -> String {
    let mut base: String = raw.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' }).take(56).collect();
    if base.trim_matches('_').is_empty() {
        base = "marker".into();
    }
    let mut name = base.clone();
    let mut n = 2;
    while taken.contains(&name) {
        name = format!("{base}_{n}");
        n += 1;
    }
    taken.push(name.clone());
    name
}

/// A video clip placed on a track, in project frames.
struct Placed {
    name: String,
    media: usize,
    start: i64,
    end: i64,
    /// Source frame (project rate, from the media's start) at `start`.
    src_in: i64,
    speed: f64,
    fade_in: f64,
}

/// Imports an OTIO Timeline (or bare Stack) as a new stack. `base` resolves
/// relative media URLs (the .otio file's folder); media inside
/// `project_dir` is stored relative to it. A project with no nodes takes
/// the timeline's frame rate.
pub fn import(p: &Project, doc: &J, base: Option<&Path>, project_dir: Option<&Path>) -> Result<Imported, String> {
    let tracks = match schema(doc) {
        "Timeline" => &doc["tracks"],
        "Stack" => doc,
        "" => return Err("this is not an OTIO document (no OTIO_SCHEMA); export the timeline as .otio".into()),
        other => return Err(format!("expected an OTIO Timeline, got {other}")),
    };
    let children = tracks["children"].as_array().ok_or("the timeline has no tracks")?;
    let name = doc["name"].as_str().filter(|s| !s.is_empty()).unwrap_or("Timeline").to_string();
    let mut report = Vec::new();
    let mut cmds = Vec::new();

    // Frame rate: the first clip's, adopted by an empty project.
    let first_rate = children.iter().flat_map(|t| t["children"].as_array().into_iter().flatten()).find_map(rate_of);
    let mut settings = p.settings.clone();
    if let Some(rate) = first_rate {
        let r = rational_of(rate);
        if p.nodes.is_empty() {
            settings.frame_rate = r;
        } else if (r.as_f64() - settings.frame_rate.as_f64()).abs() > 0.005 {
            report.push(format!("the timeline is {rate:.3} fps and the project {:.3} fps; times were converted to the project's rate", settings.frame_rate.as_f64()));
        }
    }
    let fps = settings.frame_rate.as_f64();
    let frames = |s: f64| (s * fps).round() as i64;

    let mut medias: Vec<Media> = Vec::new();
    let mut tracks_v: Vec<Vec<Placed>> = Vec::new();
    let mut audio: Vec<AudioClip> = Vec::new();
    let mut taken: Vec<String> = p.markers.keys().cloned().collect();
    let mut audio_names: Vec<String> = p.audio.iter().map(|c| c.name.clone()).collect();
    let mut markers: Vec<(String, i64, String)> = Vec::new();
    let mut add_marker = |m: &J, at: f64, markers: &mut Vec<(String, i64, String)>| {
        let raw = m["name"].as_str().unwrap_or("marker");
        let note = m["comment"].as_str().filter(|c| !c.is_empty()).map_or_else(|| raw.to_string(), |c| format!("{raw}: {c}"));
        markers.push((marker_name(raw, &mut taken), frames(at), note));
    };
    for m in tracks["markers"].as_array().into_iter().flatten() {
        if let Some((s, _)) = range(&m["marked_range"]) {
            add_marker(m, s, &mut markers);
        }
    }

    let mut end = 0i64;
    for (ti, track) in children.iter().enumerate() {
        let kind = track["kind"].as_str().unwrap_or("Video");
        let tname = track["name"].as_str().unwrap_or("").to_string();
        if schema(track) != "Track" {
            report.push(format!("track {} is a {} (nested stacks are not imported)", ti + 1, schema(track)));
            continue;
        }
        for m in track["markers"].as_array().into_iter().flatten() {
            if let Some((s, _)) = range(&m["marked_range"]) {
                add_marker(m, s, &mut markers);
            }
        }
        let mut placed: Vec<Placed> = Vec::new();
        let mut pos = 0.0f64;
        let mut pending: Option<(f64, f64)> = None;
        for item in track["children"].as_array().into_iter().flatten() {
            let label = item["name"].as_str().unwrap_or("").to_string();
            match schema(item) {
                "Gap" => pos += range(&item["source_range"]).map_or(0.0, |r| r.1),
                "Transition" => {
                    let (i, o) = (seconds(&item["in_offset"]).unwrap_or(0.0), seconds(&item["out_offset"]).unwrap_or(0.0));
                    if kind == "Video" {
                        let tt = item["transition_type"].as_str().unwrap_or("");
                        if tt != "SMPTE_Dissolve" {
                            report.push(format!("transition {label:?} ({tt}) on {tname} was imported as a dissolve"));
                        }
                        if let Some(prev) = placed.last_mut() {
                            prev.end += frames(o);
                        }
                        pending = Some((i, o));
                    } else {
                        report.push(format!("audio transition {label:?} on {tname} was not imported"));
                    }
                }
                "Clip" => {
                    let Some((src, dur)) = range(&item["source_range"]) else {
                        report.push(format!("clip {label:?} on {tname} has no source range; skipped"));
                        continue;
                    };
                    let start = pos;
                    pos += dur;
                    for m in item["markers"].as_array().into_iter().flatten() {
                        if let Some((s, _)) = range(&m["marked_range"]) {
                            add_marker(m, start + (s - src), &mut markers);
                        }
                    }
                    let media = match media_of(item, base) {
                        Ok(m) => m,
                        Err(e) => {
                            report.push(format!("clip {label:?} on {tname}: {e}; skipped"));
                            continue;
                        }
                    };
                    let mut speed = 1.0;
                    for e in item["effects"].as_array().into_iter().flatten() {
                        match schema(e) {
                            "LinearTimeWarp" => speed = e["time_scalar"].as_f64().unwrap_or(1.0),
                            "FreezeFrame" => speed = 0.0,
                            other => report.push(format!("clip {label:?} on {tname}: effect {other} ({}) was not imported", e["effect_name"].as_str().unwrap_or(""))),
                        }
                    }
                    if kind == "Audio" {
                        let lname = tname.to_lowercase();
                        let role = if ["dia", "vo", "voice"].iter().any(|k| lname.contains(k)) {
                            AudioRole::Voice
                        } else if ["music", "mx"].iter().any(|k| lname.contains(k)) {
                            AudioRole::Music
                        } else {
                            AudioRole::Sfx
                        };
                        if speed != 1.0 {
                            report.push(format!("audio clip {label:?} on {tname} has a speed change; it plays at normal speed"));
                        }
                        let source_in = (src - media.start).max(0.0);
                        // Audio clip names are unique in a project.
                        let mut clip_name = if label.is_empty() { "audio".to_string() } else { label.clone() };
                        let mut n = 2;
                        while audio_names.contains(&clip_name) {
                            clip_name = format!("{label} {n}");
                            n += 1;
                        }
                        audio_names.push(clip_name.clone());
                        audio.push(AudioClip {
                            id: String::new(),
                            name: clip_name,
                            file: relative(&media.file, project_dir),
                            role,
                            start: frames(start),
                            marker: None,
                            source_in,
                            source_out: Some(source_in + dur),
                            gain_db: 0.0,
                            fade_in: 0.0,
                            fade_out: 0.0,
                            muted: false,
                        });
                        end = end.max(frames(start + dur));
                        continue;
                    }
                    let mi = match medias.iter().position(|m| m.file == media.file && m.kind == media.kind) {
                        Some(i) => i,
                        None => {
                            medias.push(media);
                            medias.len() - 1
                        }
                    };
                    let mut c = Placed {
                        name: label,
                        media: mi,
                        start: frames(start),
                        end: frames(start + dur),
                        src_in: frames((src - medias[mi].start).max(0.0)),
                        speed,
                        fade_in: 0.0,
                    };
                    if let Some((i, o)) = pending.take() {
                        // The incoming clip starts early and fades in over the outgoing one.
                        c.start -= frames(i);
                        c.src_in -= (frames(i) as f64 * speed).round() as i64;
                        c.fade_in = i + o;
                    }
                    end = end.max(c.end);
                    placed.push(c);
                }
                "Stack" => {
                    let dur = range(&item["source_range"]).map_or(0.0, |r| r.1);
                    report.push(format!("nested stack {label:?} on {tname} was not imported (a {dur:.2} s gap is left)"));
                    pos += dur;
                }
                other => report.push(format!("{other} {label:?} on {tname} was not imported")),
            }
        }
        if kind == "Video" {
            tracks_v.push(placed);
        }
    }
    if tracks_v.iter().all(Vec::is_empty) && audio.is_empty() {
        return Err(format!("nothing to import{}", if report.is_empty() { String::new() } else { format!(": {}", report.join("; ")) }));
    }

    settings.duration = settings.duration.max(end.max(1) as u32);
    if settings != p.settings {
        cmds.push(Command::SetSettings { settings });
    }
    let stack = new_id("n");
    cmds.push(Command::AddNode { kind: "stack".into(), id: Some(stack.clone()), name: Some(format!("Timeline: {name}")), position: None, params: BTreeMap::new(), inputs: BTreeMap::new() });
    let media_ids: Vec<String> = medias
        .iter()
        .enumerate()
        .map(|(i, m)| {
            let id = new_id("n");
            let params = BTreeMap::from([("file".to_string(), Param::Static(Value::String(relative(&m.file, project_dir))))]);
            cmds.push(Command::AddNode { kind: m.kind.into(), id: Some(id.clone()), name: None, position: Some([i as f32 * 220.0, -400.0]), params, inputs: BTreeMap::new() });
            id
        })
        .collect();
    // Front to back: the top video track first; within a track the later
    // clip first, so an incoming dissolve sits over the outgoing clip.
    let mut layer = 0;
    let mut x = 0.0f32;
    for track in tracks_v.iter().rev() {
        for c in track.iter().rev() {
            let id = new_id("n");
            let mut params = BTreeMap::new();
            if c.fade_in > 0.0 {
                params.insert("fade_in".to_string(), Param::Static(Value::Number(c.fade_in)));
            }
            if c.speed != 1.0 {
                params.insert("speed".to_string(), Param::Static(Value::Number(c.speed.clamp(-16.0, 16.0))));
            }
            let inputs = BTreeMap::from([("source".to_string(), media_ids[c.media].clone())]);
            let name = (!c.name.is_empty() && !p.nodes.values().any(|n| n.name == c.name)).then(|| c.name.clone());
            cmds.push(Command::AddNode { kind: "strip".into(), id: Some(id.clone()), name, position: Some([x, -200.0]), params, inputs });
            cmds.push(Command::SetTimeRange { node: id.clone(), time: Some(TimeRange { start: c.start, end: c.end, offset: c.start - c.src_in }) });
            cmds.push(Command::Connect { from: id, to: stack.clone(), port: format!("layers.{layer}") });
            layer += 1;
            x += 200.0;
        }
    }
    for (name, frame, note) in markers {
        cmds.push(Command::SetMarker { name, frame, note: Some(note) });
    }
    for clip in audio {
        cmds.push(Command::AddAudio { clip });
    }
    Ok(Imported { command: Command::Batch { commands: cmds }, stack, report })
}

/// `file` relative to the project folder when it is inside it.
fn relative(file: &Path, project_dir: Option<&Path>) -> String {
    project_dir.and_then(|d| file.strip_prefix(d).ok()).unwrap_or(file).to_string_lossy().into_owned()
}

// ---- writing OTIO -----------------------------------------------------------

fn rt(frames: f64, rate: f64) -> J {
    json!({"OTIO_SCHEMA": "RationalTime.1", "value": frames, "rate": rate})
}

fn tr(start: f64, dur: f64, rate: f64) -> J {
    json!({"OTIO_SCHEMA": "TimeRange.1", "start_time": rt(start, rate), "duration": rt(dur, rate)})
}

/// The media node a strip plays, following `source` inputs through effects.
fn media_node<'a>(p: &'a Project, strip: &Node) -> (Option<&'a Node>, bool) {
    let mut n = strip.inputs.get("source").and_then(|l| p.nodes.get(&l.node));
    let mut through = false;
    for _ in 0..16 {
        match n {
            Some(m) if matches!(m.kind.as_str(), "video" | "image" | "image_sequence") => return (Some(m), through),
            Some(m) => {
                through = true;
                n = m.inputs.get("source").and_then(|l| p.nodes.get(&l.node));
            }
            None => break,
        }
    }
    (None, through)
}

/// A strip as it goes into a track (project frames).
struct Out<'a> {
    strip: &'a Node,
    start: i64,
    end: i64,
    src_in: i64,
    speed: f64,
    fade_in: i64,
}

/// Exports `stack` (and the project's audio clips and markers when it runs
/// on project time) as an OTIO Timeline.
pub fn export(p: &Project, stack: &str, project_dir: Option<&Path>) -> Result<Exported, String> {
    let s = p.find(stack).filter(|n| n.kind == "stack").ok_or_else(|| format!("{stack:?} is not a stack node"))?;
    let rate = p.settings.frame_rate.as_f64();
    let mut report = Vec::new();
    let mut layers: Vec<(usize, &Node)> =
        s.inputs.iter().filter_map(|(k, l)| Some((k.strip_prefix("layers.")?.parse().ok()?, p.nodes.get(&l.node)?))).collect();
    layers.sort_by_key(|(i, _)| *i);

    // Back to front, each strip into the lowest track it fits in; a strip
    // fading in over the end of a track's last clip joins it as a dissolve.
    let mut tracks: Vec<Vec<Out>> = Vec::new();
    for (_, n) in layers.iter().rev() {
        if n.kind != "strip" {
            report.push(format!("layer {} ({}) is not a strip; only strips are exported", n.name, n.kind));
            continue;
        }
        let t = n.time.unwrap_or(TimeRange { start: 0, end: p.stack_length(s), offset: 0 });
        let speed = n.strip_speed(t.start);
        if n.params.get("speed").is_some_and(Param::varies) {
            report.push(format!("{} has a speed ramp; exported at its starting speed", n.name));
        }
        let fade = |k: &str| (n.param_at(k, 0.0).and_then(|v| v.as_f64()).unwrap_or(0.0) * rate).round() as i64;
        if fade("fade_out") > 0 {
            report.push(format!("{} fades out; OTIO has no fade, so the fade-out is not exported", n.name));
        }
        let o = Out { strip: n, start: t.start, end: t.end, src_in: n.strip_source_frame(t.start), speed, fade_in: fade("fade_in") };
        let fits = |track: &Vec<Out>| {
            track.iter().all(|c| o.end <= c.start || o.start >= c.end || (o.start > c.start && o.end > c.end && o.fade_in >= c.end - o.start && o.fade_in > 0))
        };
        match tracks.iter_mut().find(|t| fits(t)) {
            Some(t) => t.push(o),
            None => tracks.push(vec![o]),
        }
    }

    let mut children = Vec::new();
    for (ti, track) in tracks.iter_mut().enumerate() {
        track.sort_by_key(|c| c.start);
        let mut items = Vec::new();
        let mut pos = 0i64;
        let mut i = 0;
        while i < track.len() {
            let c = &track[i];
            let mut start = c.start;
            let mut src_in = c.src_in;
            // Dissolve from the previous clip: the cut sits mid-overlap.
            let overlap = i > 0 && track[i - 1].end > c.start;
            if overlap {
                let prev_end = track[i - 1].end;
                let cut = (c.start + prev_end) / 2;
                items.push(json!({"OTIO_SCHEMA": "Transition.1", "name": "", "transition_type": "SMPTE_Dissolve", "in_offset": rt((cut - c.start) as f64, rate), "out_offset": rt((prev_end - cut) as f64, rate), "metadata": {}}));
                src_in += ((cut - c.start) as f64 * c.speed).round() as i64;
                start = cut;
            } else if c.start > pos {
                items.push(json!({"OTIO_SCHEMA": "Gap.1", "name": "", "source_range": tr(0.0, (c.start - pos) as f64, rate), "effects": [], "markers": [], "metadata": {}}));
            }
            // A following dissolve takes this clip's tail.
            let end = match track.get(i + 1) {
                Some(next) if next.start < c.end => (next.start + c.end) / 2,
                _ => c.end,
            };
            items.push(clip_json(p, c.strip, src_in, end - start, c.speed, rate, project_dir, &mut report));
            pos = end;
            i += 1;
        }
        children.push(json!({"OTIO_SCHEMA": "Track.1", "name": format!("V{}", ti + 1), "kind": "Video", "children": items, "source_range": null, "effects": [], "markers": [], "metadata": {}}));
    }

    // Audio and markers live on project time: only a top-level stack has them.
    let top = p.holder_strip(&s.id).is_none();
    let mut markers = Vec::new();
    if top {
        let mut atracks: Vec<Vec<&AudioClip>> = Vec::new();
        let span = |c: &AudioClip| {
            let start = c.start_frame(p).unwrap_or(c.start);
            let len = c.source_out.map_or(0.0, |o| o - c.source_in);
            (start, start + (len * rate).round() as i64)
        };
        let mut clips: Vec<&AudioClip> = p.audio.iter().filter(|c| !c.muted).collect();
        clips.sort_by_key(|c| span(c).0);
        for c in clips {
            if c.source_out.is_none() {
                report.push(format!("audio clip {} plays to its file's end; exported without a length, so its range may be off", c.name));
            }
            let (a, _) = span(c);
            match atracks.iter_mut().find(|t| t.last().is_none_or(|l| span(l).1 <= a)) {
                Some(t) => t.push(c),
                None => atracks.push(vec![c]),
            }
        }
        for (ti, track) in atracks.iter().enumerate() {
            let mut items = Vec::new();
            let mut pos = 0i64;
            for c in track {
                let (a, b) = span(c);
                if a > pos {
                    items.push(json!({"OTIO_SCHEMA": "Gap.1", "name": "", "source_range": tr(0.0, (a - pos) as f64, rate), "effects": [], "markers": [], "metadata": {}}));
                }
                let file = match project_dir {
                    Some(d) if Path::new(&c.file).is_relative() => d.join(&c.file),
                    _ => PathBuf::from(&c.file),
                };
                items.push(json!({
                    "OTIO_SCHEMA": "Clip.1", "name": c.name, "effects": [], "markers": [], "metadata": {"kompy": {"role": c.role.name(), "gain_db": c.gain_db}},
                    "source_range": tr((c.source_in * rate).round(), (b - a).max(1) as f64, rate),
                    "media_reference": {"OTIO_SCHEMA": "ExternalReference.1", "name": "", "target_url": path_to_url(&file), "available_range": null, "metadata": {}},
                }));
                pos = b.max(a + 1);
            }
            children.push(json!({"OTIO_SCHEMA": "Track.1", "name": format!("A{}", ti + 1), "kind": "Audio", "children": items, "source_range": null, "effects": [], "markers": [], "metadata": {}}));
        }
        for (name, m) in &p.markers {
            markers.push(json!({"OTIO_SCHEMA": "Marker.2", "name": name, "comment": m.note, "color": "RED", "marked_range": tr(m.frame as f64, 0.0, rate), "metadata": {}}));
        }
    } else if !p.markers.is_empty() || !p.audio.is_empty() {
        report.push("this stack plays inside another stack, so project markers and audio clips were not exported".into());
    }

    let doc = json!({
        "OTIO_SCHEMA": "Timeline.1",
        "name": s.name.strip_prefix("Timeline: ").unwrap_or(&s.name),
        "global_start_time": null,
        "metadata": {"kompy": {"stack": s.id, "frame_rate": [p.settings.frame_rate.num, p.settings.frame_rate.den]}},
        "tracks": {"OTIO_SCHEMA": "Stack.1", "name": "tracks", "children": children, "source_range": null, "effects": [], "markers": markers, "metadata": {}},
    });
    Ok(Exported { doc, report })
}

#[allow(clippy::too_many_arguments)]
fn clip_json(p: &Project, strip: &Node, src_in: i64, dur: i64, speed: f64, rate: f64, project_dir: Option<&Path>, report: &mut Vec<String>) -> J {
    let (media, through) = media_node(p, strip);
    let effects = if speed != 1.0 { vec![json!({"OTIO_SCHEMA": "LinearTimeWarp.1", "name": "", "effect_name": "LinearTimeWarp", "time_scalar": speed, "metadata": {}})] } else { vec![] };
    let reference = match media {
        Some(m) => {
            if through {
                report.push(format!("{} has effects between it and its media; only the media is exported", strip.name));
            }
            let file = m.param_at("file", 0.0).and_then(|v| v.as_str().map(String::from)).unwrap_or_default();
            let path = match project_dir {
                Some(d) if Path::new(&file).is_relative() => d.join(&file),
                _ => PathBuf::from(&file),
            };
            if m.kind == "image_sequence" {
                let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("").to_string();
                let hashes = name.find('#').unwrap_or(name.len());
                let pad = name[hashes..].chars().take_while(|c| *c == '#').count();
                let start = m.param_at("start_frame", 0.0).and_then(|v| v.as_f64()).unwrap_or(0.0);
                json!({"OTIO_SCHEMA": "ImageSequenceReference.1", "name": "", "target_url_base": path_to_url(path.parent().unwrap_or(Path::new(""))) + "/",
                       "name_prefix": &name[..hashes], "name_suffix": &name[hashes + pad..], "start_frame": start, "frame_step": 1, "rate": rate,
                       "frame_zero_padding": pad, "missing_frame_policy": "error", "available_range": null, "metadata": {}})
            } else {
                json!({"OTIO_SCHEMA": "ExternalReference.1", "name": "", "target_url": path_to_url(&path), "available_range": null, "metadata": {}})
            }
        }
        None => {
            report.push(format!("{} plays Kompy content (not a media file); render it to a file to send it to an editing app", strip.name));
            json!({"OTIO_SCHEMA": "MissingReference.1", "name": "", "available_range": null, "metadata": {"kompy": {"strip": strip.id}}})
        }
    };
    json!({
        "OTIO_SCHEMA": "Clip.1", "name": strip.name, "effects": effects, "markers": [], "metadata": {"kompy": {"strip": strip.id}},
        "source_range": tr(src_in as f64, dur.max(1) as f64, rate),
        "media_reference": reference,
    })
}
