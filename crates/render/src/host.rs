//! Host-side data for `source` kinds: decoded media, rasterized text and SVG,
//! flattened path segments, and the extra uniform fields that go with them.
//! (A child module of `renderer`, so it can use the renderer's private state.)

use std::collections::{BTreeMap, VecDeque};
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use anyhow::{Context, Result, anyhow, bail};
use kompy_core::color::{ColorSpace, Detected};
use kompy_core::{Node, Value};
use kompy_media::video::VideoDecoder;

use super::{MediaEntry, Renderer, Tex, resolve_media};
use crate::kinds::{Extra, Source};
use crate::character::{self, Posing};
use crate::sources::{SvgFit, TextSystem, flatten, rasterize_svg, rasterize_svg_text};

/// What a source kind hands the shader besides its params.
#[derive(Default)]
pub(super) struct Host {
    /// Bound to the `media` texture slot.
    pub tex: Option<Arc<Tex>>,
    /// Bound to `SEG` for kinds that use segments.
    pub segments: Vec<[f32; 4]>,
    pub extra: Vec<(&'static str, Extra)>,
    /// Everything not already in the params that changes the output.
    pub sig: u64,
    /// No media at this frame (before the source's first frame or after its
    /// last): the node outputs transparent instead of holding a frame.
    pub empty: bool,
}

/// Per-renderer caches for host data.
#[derive(Default)]
pub(super) struct HostCaches {
    text: Option<TextSystem>,
    /// Keyed by the text params' hash; small, rebuilt on change.
    text_cache: VecDeque<(u64, Arc<Tex>, [f32; 2])>,
    svg_cache: VecDeque<(u64, Arc<Tex>)>,
    videos: BTreeMap<PathBuf, VideoDecoder>,
    video_frames: VecDeque<(u64, Arc<Tex>)>,
    sequence: VecDeque<(PathBuf, Option<SystemTime>, Arc<Tex>, Detected)>,
    /// Character sheets by file: one shared, locked source per character.
    sheets: BTreeMap<PathBuf, (Option<SystemTime>, Arc<String>)>,
    character_cache: VecDeque<(u64, Arc<Tex>)>,
}

fn param_str<'a>(values: &'a BTreeMap<String, Value>, name: &str) -> &'a str {
    values.get(name).and_then(|v| v.as_str()).unwrap_or("")
}

fn param_num(values: &BTreeMap<String, Value>, name: &str) -> f64 {
    values.get(name).and_then(|v| v.as_f64()).unwrap_or(0.0)
}

fn enum_index(values: &BTreeMap<String, Value>, name: &str, options: &[&str]) -> usize {
    let s = param_str(values, name);
    options.iter().position(|o| *o == s).unwrap_or(0)
}

fn hash_of(f: impl FnOnce(&mut std::collections::hash_map::DefaultHasher)) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    f(&mut h);
    h.finish()
}

fn cache_get<T: Clone>(cache: &VecDeque<(u64, T)>, key: u64) -> Option<T> {
    cache.iter().find(|(k, _)| *k == key).map(|(_, v)| v.clone())
}

fn cache_put<T>(cache: &mut VecDeque<(u64, T)>, key: u64, v: T, cap: usize) {
    cache.push_back((key, v));
    while cache.len() > cap {
        cache.pop_front();
    }
}

/// The character node's posing from its resolved params.
pub(super) fn posing_of(values: &BTreeMap<String, Value>) -> Posing {
    Posing {
        pose: param_str(values, "pose").to_string(),
        mouth: param_str(values, "mouth").to_string(),
        blink: param_num(values, "blink"),
        rotations: (1..=3).map(|i| (param_str(values, &format!("part_{i}")).to_string(), param_num(values, &format!("angle_{i}")))).collect(),
    }
}

impl Renderer {
    /// Loads (cached by file and mtime) and poses a character sheet. Returns
    /// the path, the posed sheet and the sheet's size in SVG pixels.
    pub(super) fn posed_character(
        &mut self,
        dir: Option<&Path>,
        values: &BTreeMap<String, Value>,
    ) -> Result<(PathBuf, character::Posed, (f64, f64))> {
        let file = param_str(values, "file");
        if file.is_empty() {
            bail!("no character sheet set; choose an SVG (see assets/sample_character.svg for the conventions)");
        }
        let path = resolve_media(dir, file);
        let modified = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
        let fresh = self.host.sheets.get(&path).is_some_and(|(m, _)| *m == modified);
        if !fresh {
            let text = std::fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
            self.host.sheets.insert(path.clone(), (modified, Arc::new(text)));
        }
        let text = self.host.sheets[&path].1.clone();
        let posed = character::pose(&text, &posing_of(values))?;
        let opt = resvg::usvg::Options::default();
        let tree = resvg::usvg::Tree::from_data(posed.svg.as_bytes(), &opt, &resvg::usvg::Resolvers::default()).context("parsing character sheet")?;
        let size = (tree.size().width() as f64, tree.size().height() as f64);
        Ok((path, posed, size))
    }

    /// Where a follow target is at `frame`, in project pixels from the frame
    /// centre (the same space as `position` params): a character's contact
    /// point, or a tracker's track (`track_1` .. `track_4`).
    pub(super) fn follow_point(
        &mut self,
        project: &kompy_core::Project,
        dir: Option<&Path>,
        node: &str,
        point: &str,
        frame: i64,
    ) -> Result<[f64; 2]> {
        let n = project.find(node).ok_or_else(|| anyhow!("follow: no node with id or name {node:?}"))?.clone();
        if n.kind == "tracker" {
            let kind = self.kinds.get("tracker").ok_or_else(|| anyhow!("tracker kind missing"))?;
            let values = self.param_values(project, &n, kind, frame as f64)?;
            return match values.get(point).filter(|_| point.starts_with("track_")).and_then(Value::as_vec2) {
                Some(p) => Ok(p),
                None => bail!("follow: tracker {} has no point {point:?}; use track_1 .. track_4", n.id),
            };
        }
        if n.kind != "character" {
            bail!("follow: {} ({}) is neither a character nor a tracker node", n.id, n.kind);
        }
        let kind = self.kinds.get("character").ok_or_else(|| anyhow!("character kind missing"))?;
        let values = self.param_values(project, &n, kind, frame as f64)?;
        let (_, posed, size) = self.posed_character(dir, &values)?;
        let Some(p) = posed.contacts.get(point) else {
            let names: Vec<&String> = posed.contacts.keys().collect();
            bail!("follow: character {} has no contact point {point:?}; it has: {names:?}", n.id);
        };
        let px = character::user_to_px(&posed.svg, size, *p);
        let zoom = values.get("zoom").and_then(Value::as_f64).unwrap_or(1.0);
        let pos = values.get("position").and_then(Value::as_vec2).unwrap_or([0.0, 0.0]);
        Ok([pos[0] + (px[0] - size.0 / 2.0) * zoom, pos[1] + (px[1] - size.1 / 2.0) * zoom])
    }

    pub(super) fn prepare_source(
        &mut self,
        source: Source,
        dir: Option<&Path>,
        node: &Node,
        values: &BTreeMap<String, Value>,
        frame: i64,
        scale: f32,
        out: (u32, u32),
    ) -> Result<Host> {
        let what = || format!("{} node {} ({})", node.kind, node.id, node.name);
        match source {
            Source::Character => {
                let (path, posed, _) = self.posed_character(dir, values).with_context(what)?;
                let zoom = param_num(values, "zoom").max(1e-3) as f32;
                // Rasterized at the size it is shown: zoom x resolution scale.
                let k = zoom * scale;
                let key = hash_of(|h| (&path, &posed.svg, k.to_bits()).hash(h));
                let tex = match cache_get(&self.host.character_cache, key) {
                    Some(t) => t,
                    None => {
                        let (px, _) = rasterize_svg_text(&posed.svg, path.parent(), k).with_context(what)?;
                        let tex = Arc::new(self.upload(&px));
                        cache_put(&mut self.host.character_cache, key, tex.clone(), 16);
                        tex
                    }
                };
                Ok(Host { tex: Some(tex), sig: key, ..Default::default() })
            }
            Source::Mesh3d | Source::Light3d | Source::Render3d => {
                anyhow::bail!("{}: 3D kinds are evaluated as scenes, not image sources", what())
            }
            Source::Strip | Source::Stack => {
                anyhow::bail!("{}: timeline kinds are evaluated by the renderer, not as image sources", what())
            }
            Source::Image => {
                let (path, tex, detected) = self.load_image_tex(dir, node, values)?;
                let modified = self.media[&path].modified;
                let color = resolve_color(values, detected);
                Ok(Host { tex: Some(tex), extra: color_extra(color), sig: hash_of(|h| (path, modified, color).hash(h)), ..Default::default() })
            }
            Source::Text => {
                let text = param_str(values, "text").to_string();
                let family = param_str(values, "font").to_string();
                let weight = (enum_index(values, "weight", &crate::sources::WEIGHTS) as u16 + 1) * 100;
                let italic = enum_index(values, "style", &["normal", "italic"]) == 1;
                let stretch = enum_index(values, "stretch", &crate::sources::STRETCHES) as u16 + 1;
                let size = param_num(values, "font_size") as f32 * scale;
                let align = enum_index(values, "align", &["left", "center", "right"]) as i32;
                let tracking = param_num(values, "tracking") as f32 * scale;
                let line_height = param_num(values, "line_height") as f32;
                // The frame relative to the anchor; only huge type is cropped
                // to it, so the view joins the cache key only then.
                let pos = values.get("position").and_then(|v| v.as_vec2()).unwrap_or([0.0, 0.0]);
                let (hw, hh) = (out.0 as f32 / 2.0, out.1 as f32 / 2.0);
                let (px, py) = (pos[0] as f32 * scale, pos[1] as f32 * scale);
                let view = [-hw - px, -hh - py, hw - px, hh - py];
                let huge = size * line_height.max(1.0) * (1 + text.lines().count()) as f32 > 4096.0 || size * text.len() as f32 > 8192.0;
                let key = hash_of(|h| {
                    (&text, &family, weight, italic, stretch, size.to_bits(), align, tracking.to_bits(), line_height.to_bits()).hash(h);
                    if huge {
                        view.map(f32::to_bits).hash(h);
                    }
                });
                let (tex, anchor) = match self.host.text_cache.iter().find(|(k, _, _)| *k == key) {
                    Some((_, t, a)) => (t.clone(), *a),
                    None => {
                        let ts = self.host.text.get_or_insert_with(TextSystem::new);
                        let face = crate::sources::Face { family: &family, weight, italic, stretch };
                        let raster = ts.rasterize(&text, face, size, align, tracking, line_height, view);
                        let tex = Arc::new(self.upload(&raster.pixels));
                        self.host.text_cache.push_back((key, tex.clone(), raster.anchor));
                        while self.host.text_cache.len() > 16 {
                            self.host.text_cache.pop_front();
                        }
                        (tex, raster.anchor)
                    }
                };
                Ok(Host { tex: Some(tex), extra: vec![("anchor", Extra::Vec2(anchor))], sig: key, ..Default::default() })
            }
            Source::Svg => {
                let file = param_str(values, "file");
                if file.is_empty() {
                    bail!("{} has no file set", what());
                }
                let path = resolve_media(dir, file);
                let modified = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
                let fit = match param_str(values, "fit") {
                    "fill" => SvgFit::Fill,
                    "none" => SvgFit::None,
                    _ => SvgFit::Fit,
                };
                let user_scale = param_num(values, "zoom") as f32;
                let key = hash_of(|h| (&path, modified, fit as u8, user_scale.to_bits(), scale.to_bits(), out).hash(h));
                let tex = match cache_get(&self.host.svg_cache, key) {
                    Some(t) => t,
                    None => {
                        let px = rasterize_svg(&path, out, fit, user_scale, scale).with_context(what)?;
                        let tex = Arc::new(self.upload(&px));
                        cache_put(&mut self.host.svg_cache, key, tex.clone(), 8);
                        tex
                    }
                };
                Ok(Host { tex: Some(tex), sig: key, ..Default::default() })
            }
            Source::Shape | Source::BezierMask => {
                let is_path = source == Source::BezierMask || param_str(values, "shape") == "path";
                let segments = match (is_path, values.get("path").and_then(|v| v.as_path())) {
                    (true, Some(p)) => {
                        // Fills treat every path as closed.
                        let closed = kompy_core::BezierPath { points: p.points.clone(), closed: true };
                        flatten(&closed, scale)
                    }
                    _ => Vec::new(),
                };
                let mut extra = vec![("seg_count", Extra::Num(segments.len() as f64))];
                if source == Source::BezierMask {
                    extra.push(("chain", Extra::Num(node.inputs.contains_key("mask") as i32 as f64)));
                }
                let sig = hash_of(|h| {
                    segments.len().hash(h);
                    for s in &segments {
                        s.map(f32::to_bits).hash(h);
                    }
                });
                Ok(Host { segments, extra, sig, ..Default::default() })
            }
            Source::Mask => {
                let chain = node.inputs.contains_key("mask");
                Ok(Host { extra: vec![("chain", Extra::Num(chain as i32 as f64))], sig: chain as u64, ..Default::default() })
            }
            Source::Video => self.video_frame(dir, node, values, frame, scale, out).with_context(what),
            Source::Sequence => {
                let pattern = param_str(values, "file");
                if pattern.is_empty() {
                    bail!("{} has no file pattern set", what());
                }
                let local = frame - node.time.map_or(0, |t| t.offset);
                if local < 0 {
                    return Ok(Host { empty: true, ..Default::default() });
                }
                let n = param_num(values, "start_frame") as i64 + local;
                let file = kompy_media::video::sequence_path(pattern, n)?;
                let path = resolve_media(dir, &file);
                let modified = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
                let Some(modified) = modified else {
                    // Past the last file the sequence has ended; a gap inside it is an error.
                    let last = kompy_media::video::sequence_range(&resolve_media(dir, pattern)).map(|r| r.1);
                    if last.is_some_and(|last| n > last) {
                        return Ok(Host { empty: true, ..Default::default() });
                    }
                    bail!("{}: sequence frame {n} not found at {}", what(), path.display());
                };
                let hit = self.host.sequence.iter().find(|(p, m, _, _)| *p == path && *m == Some(modified)).map(|e| (e.2.clone(), e.3));
                let (tex, detected) = match hit {
                    Some(x) => x,
                    None => {
                        let (px, detected) = kompy_media::still::read_image(&path).with_context(what)?;
                        let tex = Arc::new(self.upload(&px));
                        self.host.sequence.push_back((path.clone(), Some(modified), tex.clone(), detected));
                        while self.host.sequence.len() > 12 {
                            self.host.sequence.pop_front();
                        }
                        (tex, detected)
                    }
                };
                let color = resolve_color(values, detected);
                Ok(Host { tex: Some(tex), extra: color_extra(color), sig: hash_of(|h| (path, modified, color).hash(h)), ..Default::default() })
            }
        }
    }

    fn video_frame(&mut self, dir: Option<&Path>, node: &Node, values: &BTreeMap<String, Value>, frame: i64, scale: f32, out: (u32, u32)) -> Result<Host> {
        let file = param_str(values, "file");
        if file.is_empty() {
            bail!("no file set");
        }
        let path = resolve_media(dir, file);
        let modified = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
        if !self.host.videos.contains_key(&path) {
            self.host.videos.insert(path.clone(), VideoDecoder::open(&path)?);
        }
        let project_fps = self.project_fps;
        let dec = self.host.videos.get_mut(&path).unwrap();
        // Project frame -> layer-local time -> nearest source frame; outside
        // the source there is nothing to show.
        let local = frame - node.time.map_or(0, |t| t.offset);
        let t = local as f64 / project_fps;
        let src = (t * dec.info.fps_f64() + 1e-6).floor();
        if local < 0 || src >= dec.info.frames as f64 {
            return Ok(Host { empty: true, ..Default::default() });
        }
        let src = src as u64;
        let color = resolve_color(values, dec.info.color());
        let size = [dec.info.width as f32, dec.info.height as f32];
        let mut extra = color_extra(color);
        extra.push(("media_size", Extra::Vec2(size)));
        // The viewer reads a proxy when it has the pixels this view needs.
        let proxy = match dir {
            Some(d) if self.use_proxies && kompy_media::proxy::wants_proxy(&dec.info) => {
                let need = shown_size(values, size, out, scale);
                kompy_media::proxy::ensure(d, &path, &dec.info)
                    .filter(|p| src < p.frames && p.width as f32 >= need[0] - 0.5 && p.height as f32 >= need[1] - 0.5)
            }
            _ => None,
        };
        if let Some(p) = proxy {
            let key = hash_of(|h| (&p.dir, src).hash(h));
            let tex = match cache_get(&self.host.video_frames, key) {
                Some(t) => t,
                None => {
                    let img = p.frame(src)?;
                    let tex = Arc::new(self.upload_rgba8(img.width(), img.height(), img.as_raw()));
                    cache_put(&mut self.host.video_frames, key, tex.clone(), 6);
                    tex
                }
            };
            self.stats.proxy_frames += 1;
            return Ok(Host { tex: Some(tex), extra, sig: hash_of(|h| (key, color).hash(h)), ..Default::default() });
        }
        let dec = self.host.videos.get_mut(&path).unwrap();
        let key = hash_of(|h| (&path, modified, src).hash(h));
        let tex = match cache_get(&self.host.video_frames, key) {
            Some(t) => t,
            None => {
                let raw = dec.frame_raw(src)?;
                let tex = Arc::new(self.upload_rgba16(&raw));
                cache_put(&mut self.host.video_frames, key, tex.clone(), 6);
                tex
            }
        };
        Ok(Host { tex: Some(tex), extra, sig: hash_of(|h| (key, color).hash(h)), ..Default::default() })
    }

    fn load_image_tex(&mut self, dir: Option<&Path>, node: &Node, values: &BTreeMap<String, Value>) -> Result<(PathBuf, Arc<Tex>, Detected)> {
        let file = param_str(values, "file");
        if file.is_empty() {
            bail!("image node {} ({}) has no file set", node.id, node.name);
        }
        let path = resolve_media(dir, file);
        let modified = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
        let fresh = self.media.get(&path).is_some_and(|m| m.modified == modified);
        if !fresh {
            let (pixels, color) = kompy_media::still::read_image(&path)
                .with_context(|| format!("image node {} ({})", node.id, node.name))?;
            let tex = self.upload(&pixels);
            self.media.insert(path.clone(), MediaEntry { modified, tex: Arc::new(tex), color });
        }
        let m = &self.media[&path];
        Ok((path.clone(), m.tex.clone(), m.color))
    }
}

/// How many output pixels a video's frame covers (width, height), the way
/// the video shader places it: fit, fill, stretch or none (1:1).
fn shown_size(values: &BTreeMap<String, Value>, src: [f32; 2], out: (u32, u32), scale: f32) -> [f32; 2] {
    let (ow, oh) = (out.0 as f32, out.1 as f32);
    let k = match enum_index(values, "fit", &["fit", "fill", "stretch", "none"]) {
        0 => (ow / src[0]).min(oh / src[1]),
        1 => (ow / src[0]).max(oh / src[1]),
        2 => return [ow, oh],
        _ => scale,
    };
    [src[0] * k, src[1] * k]
}

/// The color space a media node decodes from: its `input_transfer` and
/// `input_gamut` params where set, each half otherwise what the file says.
fn resolve_color(values: &BTreeMap<String, Value>, detected: Detected) -> ColorSpace {
    detected.space.with_overrides(param_str(values, "input_transfer"), param_str(values, "input_gamut"))
}

fn color_extra(c: ColorSpace) -> Vec<(&'static str, Extra)> {
    vec![("media_transfer", Extra::Num(c.transfer as u8 as f64)), ("media_gamut", Extra::Num(c.gamut as u8 as f64))]
}
