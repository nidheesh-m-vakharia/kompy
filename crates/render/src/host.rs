//! Host-side data for `source` kinds: decoded media, rasterized text and SVG,
//! flattened path segments, and the extra uniform fields that go with them.
//! (A child module of `renderer`, so it can use the renderer's private state.)

use std::collections::{BTreeMap, VecDeque};
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use anyhow::{Context, Result, anyhow, bail};
use kompy_core::{Node, Value};
use kompy_media::video::VideoDecoder;

use super::{MediaEntry, Renderer, Tex, resolve_media};
use crate::kinds::{Extra, Source};
use crate::sources::{SvgFit, TextSystem, flatten, rasterize_svg};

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
    sequence: VecDeque<(PathBuf, Option<SystemTime>, Arc<Tex>, bool)>,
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

impl Renderer {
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
            Source::Mesh3d | Source::Light3d | Source::Render3d => {
                anyhow::bail!("{}: 3D kinds are evaluated as scenes, not image sources", what())
            }
            Source::Image => {
                let (path, tex, linear) = self.load_image_tex(dir, node, values)?;
                let modified = self.media[&path].modified;
                Ok(Host {
                    tex: Some(tex),
                    extra: vec![("media_is_linear", Extra::Num(linear as i32 as f64))],
                    sig: hash_of(|h| (path, modified, linear).hash(h)),
                    ..Default::default()
                })
            }
            Source::Text => {
                let text = param_str(values, "text").to_string();
                let family = param_str(values, "font").to_string();
                let size = param_num(values, "font_size") as f32 * scale;
                let align = enum_index(values, "align", &["left", "center", "right"]) as i32;
                let tracking = param_num(values, "tracking") as f32 * scale;
                let line_height = param_num(values, "line_height") as f32;
                let key = hash_of(|h| (&text, &family, size.to_bits(), align, tracking.to_bits(), line_height.to_bits()).hash(h));
                let (tex, anchor) = match self.host.text_cache.iter().find(|(k, _, _)| *k == key) {
                    Some((_, t, a)) => (t.clone(), *a),
                    None => {
                        let ts = self.host.text.get_or_insert_with(TextSystem::new);
                        let raster = ts.rasterize(&text, &family, size, align, tracking, line_height);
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
            Source::Video => self.video_frame(dir, node, values, frame).with_context(what),
            Source::Sequence => {
                let pattern = param_str(values, "file");
                if pattern.is_empty() {
                    bail!("{} has no file pattern set", what());
                }
                let local = frame - node.time.map_or(0, |t| t.offset);
                let n = param_num(values, "start_frame") as i64 + local.max(0);
                let file = kompy_media::video::sequence_path(pattern, n)?;
                let path = resolve_media(dir, &file);
                let modified = std::fs::metadata(&path)
                    .and_then(|m| m.modified())
                    .map_err(|_| anyhow!("{}: frame {n} is missing ({})", what(), path.display()))
                    .ok();
                let Some(modified) = modified else {
                    bail!("{}: sequence frame {n} not found at {}", what(), path.display());
                };
                let hit = self.host.sequence.iter().find(|(p, m, _, _)| *p == path && *m == Some(modified)).map(|e| (e.2.clone(), e.3));
                let (tex, linear) = match hit {
                    Some(x) => x,
                    None => {
                        let (px, transfer) = kompy_media::still::read_image(&path).with_context(what)?;
                        let tex = Arc::new(self.upload(&px));
                        let linear = transfer == kompy_media::Transfer::Linear;
                        self.host.sequence.push_back((path.clone(), Some(modified), tex.clone(), linear));
                        while self.host.sequence.len() > 12 {
                            self.host.sequence.pop_front();
                        }
                        (tex, linear)
                    }
                };
                Ok(Host {
                    tex: Some(tex),
                    extra: vec![("media_is_linear", Extra::Num(linear as i32 as f64))],
                    sig: hash_of(|h| (path, modified, linear).hash(h)),
                    ..Default::default()
                })
            }
        }
    }

    fn video_frame(&mut self, dir: Option<&Path>, node: &Node, values: &BTreeMap<String, Value>, frame: i64) -> Result<Host> {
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
        // Project frame -> layer-local time -> nearest source frame.
        let local = (frame - node.time.map_or(0, |t| t.offset)).max(0);
        let t = local as f64 / project_fps;
        let src = (t * dec.info.fps_f64() + 1e-6).floor() as u64;
        let src = src.min(dec.info.frames.saturating_sub(1));
        let transfer = match param_str(values, "colorspace") {
            "srgb" => 0,
            "linear" => 2,
            "bt709" => 1,
            _ => match dec.info.transfer.as_deref() {
                Some("linear") => 2,
                Some("iec61966-2-1") => 0,
                _ => 1,
            },
        };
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
        Ok(Host { tex: Some(tex), extra: vec![("media_transfer", Extra::Num(transfer as f64))], sig: hash_of(|h| (key, transfer).hash(h)), ..Default::default() })
    }

    fn load_image_tex(&mut self, dir: Option<&Path>, node: &Node, values: &BTreeMap<String, Value>) -> Result<(PathBuf, Arc<Tex>, bool)> {
        let file = param_str(values, "file");
        if file.is_empty() {
            bail!("image node {} ({}) has no file set", node.id, node.name);
        }
        let path = resolve_media(dir, file);
        let modified = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
        let fresh = self.media.get(&path).is_some_and(|m| m.modified == modified);
        if !fresh {
            let (pixels, transfer) = kompy_media::still::read_image(&path)
                .with_context(|| format!("image node {} ({})", node.id, node.name))?;
            let tex = self.upload(&pixels);
            self.media.insert(
                path.clone(),
                MediaEntry { modified, tex: Arc::new(tex), linear: transfer == kompy_media::Transfer::Linear },
            );
        }
        let m = &self.media[&path];
        Ok((path.clone(), m.tex.clone(), m.linear))
    }
}
